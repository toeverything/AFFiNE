use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet, HashMap},
    rc::{Rc, Weak},
    sync::Arc,
};

use affine_i18n::Key;
use ui::{
    App, Context, Div, Entity, EntityId, FocusHandle, Focusable, Global, InteractiveElement,
    IntoElement, KeyDownEvent, ParentElement, RenderOnce, StatefulInteractiveElement, Styled,
    WeakEntity, WeakFocusHandle, Window, div, px,
};
use ui_tokens::{FONT_SANS, icons, illustrations::IllustrationId};

mod footer;
mod header;
mod row;

use footer::confirmation;
pub(crate) use footer::{TRASH_FOOTER_HEIGHT, render_trash_footer};
use header::TrashHeader;
use row::trash_row;

use super::{
    PaneLocation,
    docs_explorer::floating_toolbar::FloatingToolbar,
    illustrations::{EmptyLayoutSpec, render_empty_layout},
    scroll::{DocRowKey, RowStyle, virtual_scroll_at_width},
};
use crate::{
    DesktopPalette,
    confirm_modal::{ConfirmAction, ConfirmFocus, ConfirmKey, OverlayScroll, confirm_key},
    doc_store::{DesktopDocStore, DocViews},
    open_mode::{OpenMode, open_route},
    split_view::DesktopRoute,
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
    ui::ViewElement::new(TrashPart::Body(TrashView {
        pane_idx,
        palette,
        shell: cx.entity(),
    }))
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

fn active_trash_confirmation(
    shell: &DesktopShellView,
    cx: &mut Context<DesktopShellView>,
) -> Option<Entity<TrashSelection>> {
    if !cx.has_global::<TrashConfirmations>() {
        return None;
    }
    let shell_id = cx.entity_id();
    cx.global_mut::<TrashConfirmations>()
        .0
        .retain(|_, (_, selection)| selection.upgrade().is_some());
    let (location, owner) = cx.global::<TrashConfirmations>().0.get(&shell_id)?;
    let active = (location.pane_index(shell) == Some(shell.state.split.active_pane))
        .then(|| owner.upgrade())
        .flatten()
        .filter(|selection| selection.read(cx).pending.is_some());
    if active.is_none() {
        cx.global_mut::<TrashConfirmations>().0.remove(&shell_id);
    }
    active
}

pub(crate) fn has_active_trash_confirm(
    shell: &DesktopShellView,
    cx: &mut Context<DesktopShellView>,
) -> bool {
    active_trash_confirmation(shell, cx).is_some()
}

/// Whether the active user may select, restore, or permanently delete trashed documents.
///
/// Mirrors `0.27.5` `trash-page.tsx:104-106` (`canManageTrash = !!isAdmin || !!isOwner`):
/// local writable workspaces are always allowed; cloud workspaces require `is_admin || is_owner`
/// when capabilities are loaded (fail-closed while loading from a live members port).
pub(crate) fn can_manage_trash(shell: &DesktopShellView) -> bool {
    if shell.is_workspace_readonly() {
        return false;
    }
    if shell.state.store.active_workspace().kind == crate::WorkspaceKind::Local {
        return true;
    }
    let Some((scope, remote, _, _)) = shell.active_cloud_workspace() else {
        return false;
    };
    if shell.cloud.access(&scope) != affine_client::AccountAccess::Active {
        return false;
    }
    if shell.collab.members.workspace.as_ref() == Some(&(scope, remote))
        && let Some(caps) = shell.collab.members.capabilities()
    {
        return caps.is_admin || caps.is_owner;
    }
    !shell.collab.has_members_port
}

pub(super) fn ensure_trash_role_loaded(shell: &Entity<DesktopShellView>, app: &mut App) {
    let should_load = {
        let shell = shell.read(app);
        shell.collab.has_members_port
            && !shell.collab.members.is_busy()
            && shell
                .active_cloud_workspace()
                .is_some_and(|(scope, remote, _, _)| {
                    shell.cloud.access(&scope) == affine_client::AccountAccess::Active
                        && shell.collab.members.workspace.as_ref() != Some(&(scope, remote))
                })
    };
    if should_load {
        shell.update(app, |shell, cx| shell.load_workspace_members(true, cx));
    }
}

pub(crate) fn capture_trash_confirm_key(
    shell: &mut DesktopShellView,
    event: &KeyDownEvent,
    window: &mut Window,
    cx: &mut Context<DesktopShellView>,
) -> bool {
    let Some(selection) = active_trash_confirmation(shell, cx) else {
        return false;
    };
    let writable = can_manage_trash(shell);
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
    if confirm && !can_manage_trash(shell) {
        return;
    }
    let (return_focus, toast) = selection.update(cx, |selection, cx| {
        let focus = selection.confirmation_focus.take();
        let toast = if confirm {
            selection.confirm(&mut shell.state)
        } else {
            selection.dismiss();
            None
        };
        cx.notify();
        (focus.and_then(|focus| focus.return_focus), toast)
    });
    if let Some(toast) = toast {
        shell.show_line_toast(toast, cx);
    }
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

    /// Delete the pending documents for good. Returns the toast of `0.27.5` when every
    /// document went.
    fn confirm(&mut self, state: &mut DesktopAppState) -> Option<&'static str> {
        let ids = self.pending.take()?;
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
        (!self.failed).then(|| Key::ShellToastPermanentlyDeleted.t(state.locale()))
    }
}

/// The toast of `0.27.5` after a restore from the trash: the title of one document from its
/// row or footer, else `doc` or `docs` from the selection bar.
fn restored_toast(state: &DesktopAppState, restored: &[String], by_title: bool) -> Option<String> {
    let locale = state.locale();
    match restored {
        [] => None,
        [id] if by_title => {
            let title = state
                .store
                .get_doc(id)
                .map(|entry| entry.meta.title.trim())
                .filter(|title| !title.is_empty())
                .unwrap_or_else(|| Key::ShellWorkbenchUntitled.t(locale));
            Some(affine_i18n::shell_toast_restored(locale, &title))
        }
        [_] => Some(Key::ShellToastDocRestored.t(locale).to_owned()),
        _ => Some(Key::ShellToastDocsRestored.t(locale).to_owned()),
    }
}

struct TrashView {
    pane_idx: usize,
    palette: DesktopPalette,
    shell: Entity<DesktopShellView>,
}

// Render both parts at the same depth and with the same type to share their pane state.
enum TrashPart {
    Header(TrashHeader),
    Body(TrashView),
}

impl RenderOnce for TrashPart {
    fn render(self, window: &mut Window, app: &mut App) -> impl IntoElement {
        match self {
            Self::Header(header) => header.render(window, app).into_any_element(),
            Self::Body(body) => body.render(window, app).into_any_element(),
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
    fn keyed(
        shell: Entity<DesktopShellView>,
        pane_idx: usize,
        window: &mut Window,
        app: &mut App,
    ) -> Option<(Self, Rc<Vec<DocRowKey>>, FocusHandle)> {
        let location = PaneLocation::read(shell.read(app), pane_idx)?;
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
        let keys = row_keys.read(app).resolve(&shell.read(app).state.store);
        Some((
            Self {
                shell,
                location,
                selection,
            },
            keys,
            focus,
        ))
    }

    /// Restore the documents of `ids`. `by_title` names one document in the toast.
    fn restore(
        &self,
        ids: impl Fn(&TrashSelection) -> Vec<String> + 'static,
        by_title: bool,
    ) -> impl Fn(&ui::ClickEvent, &mut Window, &mut App) + 'static {
        self.action(move |selection, state| {
            let restored: Vec<String> = ids(selection)
                .into_iter()
                .filter(|id| state.restore_doc(id))
                .collect();
            for id in &restored {
                selection.selected.remove(id);
            }
            selection.select_mode &= !selection.selected.is_empty();
            restored_toast(state, &restored, by_title)
        })
    }

    fn delete(
        &self,
        ids: impl Fn(&TrashSelection) -> Vec<String> + 'static,
    ) -> impl Fn(&ui::ClickEvent, &mut Window, &mut App) + 'static {
        self.action(move |selection, _| {
            let ids = ids(selection);
            if !ids.is_empty() {
                selection.pending = Some(ids);
            }
            None
        })
    }

    /// Opens a trashed document as a read-only preview in `mode`.
    pub(super) fn open_doc(&self, id: &str, mode: OpenMode, app: &mut App) {
        self.shell.update(app, |shell, cx| {
            let Some(pane_index) = self.location.pane_index(shell) else {
                return;
            };
            shell.state.split.focus_pane(pane_index);
            open_route(shell, &DesktopRoute::Doc(id.to_owned()), mode, cx);
            cx.notify();
        });
    }

    /// Run `action` on the selection and show the line toast that it returns.
    fn action(
        &self,
        action: impl Fn(&mut TrashSelection, &mut DesktopAppState) -> Option<String> + 'static,
    ) -> impl Fn(&ui::ClickEvent, &mut Window, &mut App) + 'static {
        let this = self.clone();
        move |_, window, app| {
            this.shell.update(app, |shell, cx| {
                let Some(pane_index) = this.location.pane_index(shell) else {
                    return;
                };
                if !can_manage_trash(shell) {
                    return;
                }
                let (pending, toast) = this.selection.update(cx, |selection, cx| {
                    let toast = action(selection, &mut shell.state);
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
                    (selection.pending.is_some(), toast)
                });
                if let Some(toast) = toast {
                    shell.show_line_toast(toast, cx);
                }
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
        let Some((controls, keys, focus)) =
            TrashControls::keyed(self.shell.clone(), self.pane_idx, window, app)
        else {
            return div().into_any_element();
        };
        let palette = self.palette;
        ensure_trash_role_loaded(&self.shell, app);
        let shell = self.shell.read(app);
        let locale = shell.state.locale();
        let theme = shell.state.theme;
        let writable = can_manage_trash(shell);
        let state = controls.selection.read(app);
        let selected_count = state.visible_count(&keys);
        let has_rows = !keys.is_empty();
        let select_mode = state.select_mode && writable && has_rows;

        let escape = {
            let selection = controls.selection.clone();
            move |event: &KeyDownEvent, window: &mut Window, app: &mut App| {
                // An open confirmation of the trash takes `Escape` from the root of the window.
                if event.keystroke.key != "escape"
                    || ui_kit::DismissStack::has_active_layer(window, app)
                {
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
            .snapshot(
                ui::snap_id!("desktop.trash.view"),
                Some(ui::snap_id!("desktop.workbench")),
            )
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .px(px(24.0))
            .pt(px(16.0))
            .gap(px(12.0))
            .font_family(FONT_SANS)
            .text_color(palette.text_primary);
        if select_mode {
            root = root.track_focus(&focus).on_key_down(escape);
        }
        if state.failed {
            root = root.child(
                div()
                    .text_color(palette.danger)
                    .child(Key::ShellLabelsTrashDeleteFailed.t(locale)),
            );
        }
        let pending = state.pending.is_some();
        let toolbar = if writable {
            let selected_ids = |keys: Rc<Vec<DocRowKey>>| {
                move |selection: &TrashSelection| {
                    keys.iter()
                        .filter(|key| selection.selected.contains(&key.id))
                        .map(|key| key.id.clone())
                        .collect()
                }
            };
            const PARENT: &str = "desktop.trash.view";
            FloatingToolbar {
                key: controls.location.key("trash-selection-toolbar-motion"),
                selection: select_mode.then_some(selected_count),
                snapshot: ui::snap_id!("desktop.trash.selection.toolbar"),
                count_snapshot: ui::snap_id!("desktop.trash.selection.count"),
                parent: ui::snap_id!("{PARENT}"),
                locale,
                palette,
                theme,
                allow_tooltips: !pending
                    && !shell.has_open_shell_overlay()
                    && shell.state.sidebar.popup.is_none(),
            }
            .render(window, app, |buttons| {
                let leave = controls.action(|selection, _| {
                    selection.leave_select_mode();
                    None
                });
                let restore = controls.restore(selected_ids(Rc::clone(&keys)), false);
                let (close_focus, restore_focus) = (focus.clone(), focus.clone());
                let close = buttons.button(
                    ("selection-close", ui::snap_id!("desktop.trash.select_done")),
                    icons::CLOSE,
                    None,
                    true,
                    move |event, window, app| {
                        window.focus(&close_focus, app);
                        leave(event, window, app);
                    },
                );
                let restore = buttons.button(
                    (
                        "selection-restore",
                        ui::snap_id!("desktop.trash.restore_selected"),
                    ),
                    icons::RESET,
                    Some(Key::ShellWorkbenchRestoreIt.t(locale)),
                    buttons.has_selection,
                    move |event, window, app| {
                        window.focus(&restore_focus, app);
                        restore(event, window, app);
                    },
                );
                let delete = buttons.button(
                    (
                        "selection-delete",
                        ui::snap_id!("desktop.trash.delete_selected"),
                    ),
                    icons::DELETE_PERMANENTLY,
                    Some(Key::ShellWorkbenchDeletePermanently.t(locale)),
                    buttons.has_selection,
                    controls.delete(selected_ids(Rc::clone(&keys))),
                );
                (close, Some(restore), delete)
            })
        } else {
            None
        };
        let scroll_key = controls.location.key("desktop.trash.scroll");
        root = if has_rows {
            let dates = window.use_keyed_state(
                controls.location.key("desktop.trash.created_dates"),
                app,
                |_, _| RefCell::new(None),
            );
            let shell = self.shell.read(app);
            let store = &shell.state.store;
            let root_doc = store.directory.db().root();
            let revision = root_doc.revision();
            let dates = dates.read(app);
            let cached = dates.borrow().as_ref().and_then(
                |(cached_revision, dates): &(u64, Rc<BTreeMap<String, i64>>)| {
                    (*cached_revision == revision).then(|| Rc::clone(dates))
                },
            );
            let dates = cached.unwrap_or_else(|| {
                let index = Rc::new(affine_client::collect_btree_map(
                    root_doc
                        .list_pages()
                        .unwrap_or_default()
                        .into_iter()
                        .map(|page| (page.id, page.create_date_ms)),
                ));
                dates.replace(Some((revision, Rc::clone(&index))));
                index
            });
            let render_controls = controls.clone();
            let select_bar = focus.clone();
            root.child(virtual_scroll_at_width(
                scroll_key,
                controls.location.key("desktop.trash.rows"),
                keys,
                RowStyle::Trash,
                move |key, width, app| {
                    let shell = render_controls.shell.read(app);
                    let store = &shell.state.store;
                    let selection = render_controls.selection.read(app);
                    store.get_doc(&key.id).map_or_else(
                        || div().into_any_element(),
                        |doc| {
                            trash_row(
                                &doc.meta,
                                dates.get(&key.id).copied(),
                                shell,
                                selection,
                                (palette, writable, width),
                                &render_controls,
                                &select_bar,
                            )
                        },
                    )
                },
            ))
        } else {
            root.child(render_empty_layout(
                EmptyLayoutSpec {
                    illustration: IllustrationId::Docs,
                    title: Key::ShellEmptyDocsTitle.t(locale),
                    description: Key::ShellEmptyDocsTrashDescription.t(locale),
                    illustration_snapshot: ui::snap_id!("desktop.trash.empty_illustration"),
                    title_snapshot: ui::snap_id!("desktop.trash.empty_title"),
                    description_snapshot: ui::snap_id!("desktop.trash.empty_description"),
                    snapshot_parent: ui::snap_id!("desktop.trash.view"),
                    actions: Vec::new(),
                },
                &self.shell,
                palette,
                theme,
                window,
                app,
            ))
        };
        root = root.children(toolbar);
        if pending
            && self.pane_idx == self.shell.read(app).state.split.active_pane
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

fn action_button(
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

#[cfg(test)]
mod tests {
    use super::*;
    use ui_i18n::Locale;

    #[test]
    fn trash_header_metadata_and_row_actions_follow_the_trash_route() {
        use ui::{
            AppContext as _, Application, Bounds, HeadlessPlatform, WindowBounds, WindowOptions,
            audit_frame_snapshot, point, size,
        };

        const HEADER: &str = "desktop.workbench.topbar";
        const SELECT_ALL: &str = "desktop.trash.select_all";
        let platform = HeadlessPlatform::new(1280, 800, 1.0);
        let mut state = DesktopAppState::seed_showcase(ui_tokens::ThemeMode::Light, "2026-12-02");
        let edited_ms = state.next_timestamp_ms();
        assert!(
            state
                .store
                .append_paragraph("doc-sync", "Edited before trash", edited_ms)
                .is_some()
        );
        assert!(state.trash_doc("doc-sync"));
        state.navigate_active_pane(crate::DesktopRoute::Trash);

        let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
        let handle = app.update(|cx| {
            crate::register_desktop_fonts(cx).unwrap();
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
        let window = platform.windows().into_iter().next().unwrap();
        let frame = || {
            window.request_frame();
            app.update(|cx| {
                handle
                    .update(cx, |_, window, _| window.frame_snapshot().clone())
                    .unwrap()
            })
        };
        let click = |id| {
            let rect = frame().elements[id].bounds;
            window.simulate_click(point(
                px(rect.x + rect.width / 2.0),
                px(rect.y + rect.height / 2.0),
            ));
        };

        let initial = frame();
        let topbar = &initial.elements[HEADER];
        let body = &initial.elements["desktop.trash.view"];
        let row = &initial.elements["desktop.trash.row.doc-sync"];
        let locale = Locale::En;
        assert_eq!(topbar.bounds.height, 52.0);
        assert_eq!(
            topbar.text.as_deref(),
            Some(Key::ShellWorkbenchTrash.t(locale))
        );
        assert_eq!(body.bounds.y, topbar.bounds.y + topbar.bounds.height);
        assert_eq!(row.bounds.y, body.bounds.y + 16.0);
        assert_eq!(row.bounds.height, 42.0);
        assert!(!initial.elements.contains_key(SELECT_ALL));
        assert!(initial.elements.contains_key("desktop.trash.icon.doc-sync"));
        assert!(initial.elements["desktop.trash.tags.doc-sync"].bounds.width > 0.0);
        let created = &initial.elements["desktop.trash.created.doc-sync"];
        let updated = &initial.elements["desktop.trash.updated.doc-sync"];
        assert_ne!(created.text, updated.text);
        assert!(created.bounds.x + created.bounds.width <= updated.bounds.x);
        assert!(audit_frame_snapshot(&initial).is_empty());

        click("desktop.trash.select.doc-sync");
        for label in [
            Key::ShellWorkbenchSelectAll.t(locale),
            Key::ShellWorkbenchClear.t(locale),
            Key::ShellWorkbenchSelectAll.t(locale),
        ] {
            let snapshot = frame();
            let button = &snapshot.elements[SELECT_ALL];
            assert_eq!(button.bounds.height, 24.0);
            assert_eq!(button.text.as_deref(), Some(label));
            assert_eq!(
                button.parent_id.as_deref().map(ui::harness::local_id_of),
                Some(HEADER)
            );
            let violations = audit_frame_snapshot(&snapshot);
            assert!(violations.is_empty(), "{violations:?}");
            click(SELECT_ALL);
        }
        let set_readonly = |readonly: bool| {
            app.update(|cx| {
                handle
                    .update(cx, |shell, _, cx| {
                        shell.state.store.sqlite_backing = readonly.then(|| {
                            crate::sqlite_loader::SqliteLazyBacking::new(
                                "trash-test.affine",
                                "trash-test",
                                0,
                            )
                        });
                        cx.notify();
                    })
                    .unwrap();
            });
        };
        set_readonly(true);
        let readonly = frame();
        assert!(!readonly.elements.contains_key(SELECT_ALL));
        assert!(
            readonly
                .elements
                .contains_key("desktop.topbar.readonly_sqlite_badge")
        );
        click("desktop.trash.restore.doc-sync");
        assert!(frame().elements.contains_key("desktop.trash.row.doc-sync"));
        set_readonly(false);
        click("desktop.trash.select_done");
        assert!(!frame().elements.contains_key(SELECT_ALL));

        click("desktop.trash.restore.doc-sync");
        assert!(!frame().elements.contains_key("desktop.trash.row.doc-sync"));
        click("desktop.trash.delete.doc-legacy-draft");
        assert!(frame().elements.contains_key("desktop.trash.confirm"));
        click("desktop.trash.confirm.delete");
        let empty = frame();
        assert!(
            !empty
                .elements
                .contains_key("desktop.trash.row.doc-legacy-draft")
        );
        assert!(!empty.elements.contains_key(SELECT_ALL));
        let empty_img = &empty.elements["desktop.trash.empty_illustration"];
        assert_eq!(empty_img.bounds.width, 300.0);
        assert!((empty_img.bounds.height - 220.5).abs() <= 0.5);
        assert_eq!(
            empty.elements["desktop.trash.empty_title"].text.as_deref(),
            Some(Key::ShellEmptyDocsTitle.t(locale))
        );
        assert_eq!(
            empty.elements["desktop.trash.empty_description"]
                .text
                .as_deref(),
            Some(Key::ShellEmptyDocsTrashDescription.t(locale))
        );
        assert!(audit_frame_snapshot(&empty).is_empty());
    }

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

    #[test]
    fn permanent_delete_button_is_neutral_at_rest_and_highlights_red_on_hover() {
        use std::path::PathBuf;
        use ui::{
            AppContext as _, Application, Bounds, HeadlessPlatform, MouseMoveEvent, PlatformInput,
            WindowBounds, WindowOptions, point, size,
        };
        use ui_tokens::ThemeMode;

        let hsla_rgb = |c: ui::Hsla| {
            let rgba = ui::Rgba::from(c);
            [
                (rgba.r * 255.0).round() as u8,
                (rgba.g * 255.0).round() as u8,
                (rgba.b * 255.0).round() as u8,
            ]
        };
        let channel_diff = |a: [u8; 3], b: [u8; 3]| {
            a[0].abs_diff(b[0])
                .max(a[1].abs_diff(b[1]))
                .max(a[2].abs_diff(b[2]))
        };
        let matches_blend = |pixel: [u8; 3], bg: [u8; 3], fg: [u8; 3]| {
            (65..=100).any(|pct| {
                let a = pct as f32 / 100.0;
                let blended = [
                    (bg[0] as f32 * (1.0 - a) + fg[0] as f32 * a).round() as u8,
                    (bg[1] as f32 * (1.0 - a) + fg[1] as f32 * a).round() as u8,
                    (bg[2] as f32 * (1.0 - a) + fg[2] as f32 * a).round() as u8,
                ];
                channel_diff(pixel, blended) <= 6
            })
        };

        let shot_dir = std::env::var_os("AFFINE_TRASH_HOVER_SHOT_DIR").map(PathBuf::from);
        if let Some(ref dir) = shot_dir {
            std::fs::create_dir_all(dir).expect("create trash hover shot dir");
        }

        for (theme, tag, expected_danger_soft) in [
            (ThemeMode::Light, "light", [253u8, 236, 235]),
            (ThemeMode::Dark, "dark", [46u8, 26, 24]),
        ] {
            let palette = crate::palette_for(theme);
            let danger_soft_rgb = hsla_rgb(palette.danger_soft);
            assert!(
                channel_diff(danger_soft_rgb, expected_danger_soft) <= 1,
                "{tag}: danger_soft {danger_soft_rgb:?} != {expected_danger_soft:?}"
            );
            let rest_icon_rgb = hsla_rgb(palette.text_secondary);
            let muted_icon_rgb = hsla_rgb(palette.text_muted);
            let danger_icon_rgb = hsla_rgb(palette.danger);

            let mut state = DesktopAppState::seed_showcase(theme, "2026-12-02");
            assert!(state.trash_doc("doc-sync"));
            state.navigate_active_pane(crate::DesktopRoute::Trash);
            let platform = HeadlessPlatform::new(1280, 800, 1.0);
            let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
            let handle = app.update(|cx| {
                crate::register_desktop_fonts(cx).expect("desktop fonts");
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
                .expect("desktop window")
            });
            let window = platform.windows().into_iter().next().expect("window");
            let move_to = |pos| {
                window.dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                    position: pos,
                    ..Default::default()
                }));
                window.request_frame();
            };
            let capture = || {
                app.update(|cx| {
                    handle
                        .update(cx, |_, window, _| {
                            (
                                window.frame_snapshot().clone(),
                                window.render_to_image().expect("trash png"),
                            )
                        })
                        .unwrap()
                })
            };
            let sample_button = |snap: &ui::FrameSnapshot, image: &image::RgbaImage, id: &str| {
                let b = snap.elements[id].bounds;
                let bg_px = image.get_pixel((b.x + b.width / 2.0) as u32, (b.y + 2.0) as u32);
                let bg = [bg_px[0], bg_px[1], bg_px[2]];
                let mut peak = bg;
                let mut max_dist = 0u32;
                let x0 = (b.x + 4.0).floor() as u32;
                let x1 = (b.right() - 4.0).ceil() as u32;
                let y0 = (b.y + 4.0).floor() as u32;
                let y1 = (b.bottom() - 4.0).ceil() as u32;
                for py in y0..y1 {
                    for px_x in x0..x1 {
                        let p = image.get_pixel(px_x, py);
                        let rgb = [p[0], p[1], p[2]];
                        let dist = (rgb[0] as i32 - bg[0] as i32).unsigned_abs()
                            + (rgb[1] as i32 - bg[1] as i32).unsigned_abs()
                            + (rgb[2] as i32 - bg[2] as i32).unsigned_abs();
                        if dist > max_dist {
                            max_dist = dist;
                            peak = rgb;
                        }
                    }
                }
                (b, bg, peak)
            };

            // At rest: neutral icon (text_secondary) and no red hover fill.
            window.request_frame();
            move_to(point(px(4.0), px(4.0)));
            let target_id = "desktop.trash.delete.doc-sync";
            let other_id = "desktop.trash.delete.doc-legacy-draft";
            let (rest_snap, rest_img) = capture();
            let (rect, rest_bg, rest_peak) = sample_button(&rest_snap, &rest_img, target_id);
            assert!(
                channel_diff(rest_bg, danger_soft_rgb) > 10,
                "{tag}: rest bg {rest_bg:?} must not be danger_soft {danger_soft_rgb:?}"
            );
            assert!(
                rest_peak[0].abs_diff(rest_peak[2]) <= 8
                    && matches_blend(rest_peak, rest_bg, rest_icon_rgb),
                "{tag}: rest icon peak {rest_peak:?} (bg={rest_bg:?}) != neutral {rest_icon_rgb:?}"
            );

            // Hovered: danger_soft fill + danger icon on hovered row only.
            move_to(point(
                px(rect.x + rect.width / 2.0),
                px(rect.y + rect.height / 2.0),
            ));
            let (hover_snap, hover_img) = capture();
            let (_, hover_bg, hover_peak) = sample_button(&hover_snap, &hover_img, target_id);
            let (_, other_bg, other_peak) = sample_button(&hover_snap, &hover_img, other_id);
            assert!(
                channel_diff(hover_bg, danger_soft_rgb) <= 2,
                "{tag}: hover bg {hover_bg:?} != danger_soft {danger_soft_rgb:?}"
            );
            assert!(
                hover_peak[0] > hover_peak[1] + 90
                    && hover_peak[0] > hover_peak[2] + 90
                    && matches_blend(hover_peak, hover_bg, danger_icon_rgb),
                "{tag}: hover icon peak {hover_peak:?} (bg={hover_bg:?}) != danger {danger_icon_rgb:?}"
            );
            assert!(
                channel_diff(other_bg, danger_soft_rgb) > 10,
                "{tag}: unhovered row bg {other_bg:?} must not be danger_soft"
            );
            assert!(
                other_peak[0].abs_diff(other_peak[2]) <= 8
                    && matches_blend(other_peak, other_bg, rest_icon_rgb),
                "{tag}: unhovered row icon peak {other_peak:?} must stay neutral"
            );

            if let Some(ref dir) = shot_dir {
                assert_eq!(hover_img.dimensions(), (1280, 800));
                hover_img
                    .save(dir.join(format!("trash-delete-hover-{tag}.png")))
                    .expect("save trash hover screenshot");
            }

            // Read-only workspace: muted icon and no danger hover highlight.
            app.update(|cx| {
                handle
                    .update(cx, |shell, _, cx| {
                        shell.state.store.sqlite_backing =
                            Some(crate::sqlite_loader::SqliteLazyBacking::new(
                                "trash-hover-ro.affine",
                                "trash-hover-ro",
                                0,
                            ));
                        cx.notify();
                    })
                    .unwrap();
            });
            window.request_frame();
            move_to(point(
                px(rect.x + rect.width / 2.0),
                px(rect.y + rect.height / 2.0),
            ));
            let (ro_snap, ro_img) = capture();
            let (_, ro_bg, ro_peak) = sample_button(&ro_snap, &ro_img, target_id);
            assert!(
                channel_diff(ro_bg, danger_soft_rgb) > 10 && ro_bg[0].abs_diff(ro_bg[2]) <= 4,
                "{tag}: readonly bg {ro_bg:?} must stay neutral (not danger_soft {danger_soft_rgb:?})"
            );
            assert!(
                ro_peak[0].abs_diff(ro_peak[2]) <= 8
                    && matches_blend(ro_peak, ro_bg, muted_icon_rgb),
                "{tag}: readonly icon peak {ro_peak:?} (bg={ro_bg:?}) != muted {muted_icon_rgb:?}"
            );
        }
    }

    #[test]
    fn trash_rows_follow_open_mode_modifiers_middle_click_and_select_mode() {
        use ui::{
            AppContext as _, Application, Bounds, HeadlessPlatform, Modifiers, MouseButton,
            MouseDownEvent, MouseUpEvent, PlatformInput, WindowBounds, WindowOptions, point, size,
        };
        use ui_tokens::ThemeMode;

        #[derive(Clone, Copy, Debug)]
        enum Outcome {
            Active,
            NewTab,
            Split,
            Select,
        }

        let none = Modifiers::default();
        let cmd = Modifiers {
            platform: true,
            ..Default::default()
        };
        let ctrl = Modifiers {
            control: true,
            ..Default::default()
        };
        let alt = Modifiers {
            alt: true,
            ..Default::default()
        };
        let cmd_alt = Modifiers {
            platform: true,
            alt: true,
            ..Default::default()
        };
        let shift = Modifiers {
            shift: true,
            ..Default::default()
        };

        for (width, readonly, button, modifiers, outcome) in [
            (1280, false, MouseButton::Left, none, Outcome::Active),
            (1280, false, MouseButton::Left, cmd, Outcome::NewTab),
            (1280, false, MouseButton::Left, ctrl, Outcome::NewTab),
            (1280, false, MouseButton::Left, alt, Outcome::Split),
            (1280, false, MouseButton::Left, cmd_alt, Outcome::Split),
            (600, false, MouseButton::Left, alt, Outcome::Active),
            (600, false, MouseButton::Left, cmd_alt, Outcome::Active),
            (1280, false, MouseButton::Middle, none, Outcome::NewTab),
            (1280, false, MouseButton::Left, shift, Outcome::Select),
            (1280, true, MouseButton::Left, shift, Outcome::Active),
        ] {
            let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
            assert!(state.trash_doc("doc-sync"));
            if readonly {
                state.store.sqlite_backing = Some(crate::sqlite_loader::SqliteLazyBacking::new(
                    "trash-open-mode.affine",
                    "trash-open-mode",
                    0,
                ));
            }
            state.navigate_active_pane(DesktopRoute::Trash);

            let platform = HeadlessPlatform::new(width, 800, 1.0);
            let app = Application::with_platform(platform.clone()).run_embedded(|_| {});
            let handle = app.update(|cx| {
                crate::register_desktop_fonts(cx).unwrap();
                cx.open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            point(px(0.0), px(0.0)),
                            size(px(width as f32), px(800.0)),
                        ))),
                        ..WindowOptions::default()
                    },
                    |_, cx| cx.new(|cx| DesktopShellView::new(state, cx)),
                )
                .unwrap()
            });
            let window = platform.windows().into_iter().next().unwrap();
            let press = |id: &str, button: MouseButton, modifiers: Modifiers| {
                window.request_frame();
                let center = app.update(|cx| {
                    handle
                        .update(cx, |_, window, _| {
                            let b = window.frame_snapshot().elements[id].bounds;
                            point(px(b.x + b.width / 2.0), px(b.y + b.height / 2.0))
                        })
                        .unwrap()
                });
                window.dispatch_input(PlatformInput::MouseDown(MouseDownEvent {
                    button,
                    position: center,
                    modifiers,
                    click_count: 1,
                    first_mouse: false,
                }));
                window.dispatch_input(PlatformInput::MouseUp(MouseUpEvent {
                    button,
                    position: center,
                    modifiers,
                    click_count: 1,
                }));
                window.request_frame();
            };

            let tabs_before = app.update(|cx| {
                handle
                    .update(cx, |shell, _, _| shell.state.split.panes[0].tabs.len())
                    .unwrap()
            });
            let case = format!("{width} ro={readonly} {button:?} {modifiers:?} -> {outcome:?}");
            press("desktop.trash.open.doc-sync", button, modifiers);

            let doc_route = DesktopRoute::Doc("doc-sync".into());
            app.update(|cx| {
                handle
                    .update(cx, |shell, window, _| {
                        let split = &shell.state.split;
                        match outcome {
                            Outcome::Active => {
                                assert_eq!(split.active().active_route(), &doc_route, "{case}");
                                assert_eq!(split.panes.len(), 1, "{case}");
                                assert_eq!(split.panes[0].tabs.len(), tabs_before, "{case}");
                            }
                            Outcome::NewTab => {
                                assert_eq!(
                                    split.active().active_route(),
                                    &DesktopRoute::Trash,
                                    "{case}"
                                );
                                assert_eq!(split.panes[0].tabs.len(), tabs_before + 1, "{case}");
                                assert_eq!(
                                    &split.panes[0].tabs.last().unwrap().route,
                                    &doc_route,
                                    "{case}"
                                );
                            }
                            Outcome::Split => {
                                assert_eq!(split.panes.len(), 2, "{case}");
                                assert_eq!(split.panes[1].active_route(), &doc_route, "{case}");
                            }
                            Outcome::Select => {
                                assert_eq!(
                                    split.active().active_route(),
                                    &DesktopRoute::Trash,
                                    "{case}"
                                );
                                assert_eq!(split.panes.len(), 1, "{case}");
                                assert_eq!(split.panes[0].tabs.len(), tabs_before, "{case}");
                                assert!(
                                    window
                                        .frame_snapshot()
                                        .elements
                                        .contains_key("desktop.trash.select_all"),
                                    "{case}"
                                );
                            }
                        }
                    })
                    .unwrap();
            });

            // While in select mode, primary and middle clicks on a row never navigate away.
            if matches!(outcome, Outcome::Select) {
                press("desktop.trash.open.doc-sync", MouseButton::Middle, none);
                press("desktop.trash.open.doc-sync", MouseButton::Left, cmd);
                app.update(|cx| {
                    handle
                        .update(cx, |shell, _, _| {
                            let split = &shell.state.split;
                            assert_eq!(split.active().active_route(), &DesktopRoute::Trash);
                            assert_eq!(split.panes.len(), 1);
                            assert_eq!(split.panes[0].tabs.len(), tabs_before);
                        })
                        .unwrap();
                });
            }
        }
    }
}
