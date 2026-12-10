use std::{fmt::Write as _, rc::Rc};

use affine_client::remote::{CommentDraftTarget, CommentEntry, comment_plain_text};
use affine_i18n::Key;
use ui::{
    App, ClipboardItem, Entity, FocusHandle, InteractiveElement, IntoElement, ParentElement,
    RenderOnce, SharedString, StatefulInteractiveElement, Styled, Window, div,
    prelude::FluentBuilder as _, px, svg,
};
use ui_i18n::Locale;
use ui_tokens::icons;

use super::{ROOT, authored_by, button};
use crate::{
    DesktopPalette, DesktopShellView,
    cloud::comments::{CommentAction, Composer},
    motion::anchored_overlay::{OverlayPlacement, TriggerBounds, trigger_probe},
    sidebar::popover::menu_popover,
    widgets::menu_item::{apply_menu_row_hover, menu_label, menu_surface},
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Action {
    Reply,
    CopyLink,
    Edit,
    Delete,
}

impl Action {
    fn key(self) -> &'static str {
        match self {
            Self::Reply => "desktop.comments.reply",
            Self::CopyLink => "desktop.comments.copy_link",
            Self::Edit => "desktop.comments.edit",
            Self::Delete => "desktop.comments.delete",
        }
    }

    fn snapshot_id(self, id: &str) -> ui::SnapshotId {
        match self {
            Self::Reply => ui::snap_id!("desktop.comments.reply.{id}"),
            Self::CopyLink => ui::snap_id!("desktop.comments.copy_link.{id}"),
            Self::Edit => ui::snap_id!("desktop.comments.edit.{id}"),
            Self::Delete => ui::snap_id!("desktop.comments.delete.{id}"),
        }
    }

    fn label(self, locale: Locale) -> &'static str {
        match self {
            Self::Reply => Key::CollabDiscussionReply,
            Self::CopyLink => Key::ShellSurfacePeekCopy,
            Self::Edit => Key::CollabDiscussionEdit,
            Self::Delete => Key::CollabDiscussionDelete,
        }
        .t(locale)
    }
}

pub(super) fn action_group(id: &str, parent: Option<&str>) -> SharedString {
    format!("desktop.comments.group.{}", ui::hash(&(id, parent))).into()
}

pub(super) struct Actions {
    id: String,
    parent: Option<String>,
    writable: bool,
    busy: bool,
    owned: bool,
    plain: bool,
    resolved: bool,
    delete_focus: FocusHandle,
    shell: Entity<DesktopShellView>,
    locale: Locale,
    palette: DesktopPalette,
}

struct Menu {
    open: bool,
    trigger: FocusHandle,
    panel: FocusHandle,
    rows: [FocusHandle; 4],
}

impl Actions {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn new(
        entry: &CommentEntry,
        parent: Option<&str>,
        resolved: bool,
        (writable, busy): (bool, bool),
        user: Option<&str>,
        delete_focus: &FocusHandle,
        shell: &Entity<DesktopShellView>,
        locale: Locale,
        palette: DesktopPalette,
    ) -> Self {
        let owned = user.is_some_and(|user| authored_by(entry, user));
        Self {
            id: entry.id.clone(),
            parent: parent.map(str::to_owned),
            writable,
            busy,
            owned,
            plain: owned && comment_plain_text(&entry.content).is_some(),
            resolved,
            delete_focus: delete_focus.clone(),
            shell: shell.clone(),
            locale,
            palette,
        }
    }
}

impl RenderOnce for Actions {
    fn render(self, window: &mut Window, app: &mut App) -> impl IntoElement {
        let shell = self.shell.read(app);
        let Some((request, target)) = shell.cloud.comments.session.request() else {
            return div();
        };
        let scope = request.scope().clone();
        let doc = target.doc_id.clone();
        let workspace = target.workspace_id.clone();
        let thread = self.parent.clone().unwrap_or_else(|| self.id.clone());
        let key = ui::hash(&(&scope, &workspace, &doc, &self.id, &self.parent));
        let theme = shell.state.theme;
        let editing = matches!(
            shell.cloud.comments.composer.as_ref(),
            Some(Composer::Edit { id, parent, .. }) if id == &self.id && parent == &self.parent
        );
        let palette = self.palette;
        if editing {
            return div();
        }
        let root = self.parent.is_none();
        let actions = [
            (Action::Reply, self.writable, !self.resolved),
            (Action::CopyLink, root, true),
            (Action::Edit, self.writable && self.plain, !self.resolved),
            (Action::Delete, self.writable && self.owned, true),
        ];

        let mut buttons = div().flex().items_center().flex_shrink(0.0).gap(px(8.0));
        if root && self.writable {
            let id = self.id.clone();
            let shell = self.shell.clone();
            let request = request.clone();
            let resolve = !self.resolved;
            let label = if resolve {
                Key::CollabDiscussionResolve
            } else {
                Key::CollabDiscussionUnresolve
            }
            .t(self.locale);
            let control = icon_button(
                ("desktop.comments.resolve", key),
                icons::DONE,
                palette,
                !self.busy,
            )
            .snapshot(ui::snap_id!("desktop.comments.resolve.{id}"), Some(ROOT))
            .snapshot_text(label);
            buttons = buttons.child(control.when(!self.busy, |control| {
                control.on_click(move |_, _, app| {
                    app.stop_propagation();
                    shell.update(app, |view, cx| {
                        if view.cloud.comments.session.accepts(&request)
                            && view
                                .cloud
                                .comments
                                .rows
                                .threads
                                .iter()
                                .any(|row| row.entry.id == id && row.resolved != resolve)
                        {
                            view.run_comment_action(
                                CommentAction::Resolve(id.clone(), resolve),
                                None,
                                cx,
                            );
                        }
                    });
                })
            }));
        }
        if !actions.iter().any(|(_, show, _)| *show) {
            return div();
        }

        let menu =
            window.use_keyed_state(("desktop.comments.actions.state", key), app, |_, cx| Menu {
                open: false,
                trigger: cx.focus_handle(),
                panel: cx.focus_handle(),
                rows: std::array::from_fn(|_| cx.focus_handle()),
            });
        let state = menu.read(app);
        let open = state.open;
        let trigger_focus = state.trigger.clone();
        let panel_focus = state.panel.clone();
        let row_focuses = state.rows.clone();
        let bounds = TriggerBounds::default();
        let toggle = menu.clone();
        let first_focus = actions
            .iter()
            .position(|(_, show, enabled)| *show && *enabled)
            .map(|index| row_focuses[index].clone());
        let toggle_panel = panel_focus.clone();
        let toggle_menu = Rc::new(move |window: &mut Window, app: &mut App| {
            if toggle.read(app).open {
                close_menu(&toggle, window, app);
            } else {
                toggle.update(app, |state, _| state.open = true);
                window.focus(first_focus.as_ref().unwrap_or(&toggle_panel), app);
                window.refresh();
            }
        });
        let trigger = icon_button(
            ("desktop.comments.actions", key),
            icons::MORE_HORIZONTAL,
            palette,
            !self.busy,
        )
        .snapshot(
            ui::snap_id!("desktop.comments.actions.{}", self.id),
            Some(ROOT),
        )
        .snapshot_text(Key::ShellWorkbenchQsGroupActions.t(self.locale))
        .snapshot_focused(trigger_focus.is_focused(window))
        .focus_visible(move |style| style.bg(palette.bg_active))
        .relative()
        .child(trigger_probe(bounds.clone()))
        .when(open, |trigger| trigger.bg(palette.bg_active))
        .when(!self.busy, |trigger| {
            let toggle = toggle_menu.clone();
            trigger.on_click(move |_, window, app| {
                app.stop_propagation();
                toggle(window, app);
            })
        });
        let show_buttons = open || trigger_focus.contains_focused(window, app);
        let group = action_group(&self.id, self.parent.as_deref());
        buttons = buttons
            .child(trigger)
            .rounded(px(4.0))
            .bg(palette.bg_canvas)
            .when(!show_buttons, |buttons| {
                buttons
                    .invisible()
                    .group_hover(group, |style| style.visible())
            });
        let toolbar = div().flex_shrink(0.0).child(
            div()
                .id(("desktop.comments.toolbar", key))
                .track_focus(&trigger_focus)
                .tab_stop(!self.busy)
                .when(!self.busy, |toolbar| {
                    toolbar.on_key_down(move |event, window, app| {
                        if trigger_focus.is_focused(window)
                            && matches!(event.keystroke.key.as_str(), "enter" | "space")
                        {
                            toggle_menu(window, app);
                            window.prevent_default();
                            app.stop_propagation();
                        }
                    })
                })
                .child(buttons),
        );
        if !open {
            return toolbar;
        }

        let tab_stops: Vec<_> = actions
            .iter()
            .zip(&row_focuses)
            .filter(|((_, show, enabled), _)| *show && *enabled && !self.busy)
            .map(|(_, focus)| focus.clone())
            .collect();
        let mut panel = menu_surface(("desktop.comments.action_menu", key), theme, palette)
            .min_w(px(136.0))
            .snapshot(
                ui::snap_id!("desktop.comments.action_menu.{}", self.id),
                Some(ROOT),
            )
            .on_key_down(move |event, window, app| {
                let backward = match event.keystroke.key.as_str() {
                    "up" => true,
                    "down" => false,
                    "tab" => event.keystroke.modifiers.shift,
                    _ => return,
                };
                let count = tab_stops.len();
                if count > 0 {
                    let focused = tab_stops.iter().position(|focus| focus.is_focused(window));
                    let next = match (focused, backward) {
                        (Some(index), true) => (index + count - 1) % count,
                        (Some(index), false) => (index + 1) % count,
                        (None, true) => count - 1,
                        (None, false) => 0,
                    };
                    window.focus(&tab_stops[next], app);
                }
                window.prevent_default();
                app.stop_propagation();
            });
        for ((action, show, enabled), row_focus) in actions.into_iter().zip(&row_focuses) {
            if !show {
                continue;
            }
            let enabled = enabled && !self.busy;
            let name = action.key();
            let label = action.label(self.locale);
            let danger = action == Action::Delete;
            let row = apply_menu_row_hover(
                div()
                    .id((name, key))
                    .snapshot(action.snapshot_id(&self.id), Some(ROOT))
                    .snapshot_text(label)
                    .h(px(30.0))
                    .w_full()
                    .px(px(8.0))
                    .flex()
                    .items_center()
                    .rounded(px(4.0))
                    .text_size(px(13.0))
                    .text_color(if enabled {
                        palette.text_primary
                    } else {
                        palette.text_muted
                    })
                    .when(enabled, |row| {
                        row.track_focus(row_focus)
                            .tab_stop(true)
                            .cursor_pointer()
                            .focus_visible(move |style| style.bg(palette.hover_color))
                    })
                    .child(menu_label(label)),
                name,
                enabled,
                danger,
                palette,
            );
            panel = panel.child(row.when(enabled, |row| {
                let shell = self.shell.clone();
                let menu = menu.clone();
                let id = self.id.clone();
                let parent = self.parent.clone();
                let thread = thread.clone();
                let doc = doc.clone();
                let scope = scope.clone();
                let workspace = workspace.clone();
                let request = request.clone();
                let delete_focus = self.delete_focus.clone();
                let activate = Rc::new(move |window: &mut Window, app: &mut App| {
                    close_menu(&menu, window, app);
                    shell.update(app, |view, cx| {
                        if !view.cloud.comments.session.accepts(&request)
                            || view.cloud.comments.busy
                        {
                            return;
                        }
                        let Some(row) = view
                            .cloud
                            .comments
                            .rows
                            .threads
                            .iter()
                            .find(|row| row.entry.id == thread)
                        else {
                            return;
                        };
                        let Some(entry) = view.cloud.comments.rows.entry(&id, parent.as_deref())
                        else {
                            return;
                        };
                        if action == Action::CopyLink {
                            let url = comment_link(scope.origin.as_str(), &workspace, &doc, entry);
                            cx.write_to_clipboard(ClipboardItem::new_string(url));
                            DesktopShellView::show_copied_link_toast(cx);
                        } else if view.comments_writable(&doc) {
                            let owned = authored_by(entry, &scope.user_id);
                            match action {
                                Action::Reply if !row.resolved => view.open_comment_composer(
                                    Composer::New(CommentDraftTarget::Reply(thread.clone())),
                                    cx,
                                ),
                                Action::Edit
                                    if owned
                                        && !row.resolved
                                        && comment_plain_text(&entry.content).is_some() =>
                                {
                                    view.open_comment_composer(
                                        Composer::Edit {
                                            id: id.clone(),
                                            parent: parent.clone(),
                                            original: entry.content.clone(),
                                        },
                                        cx,
                                    );
                                }
                                Action::Delete if owned => {
                                    view.cloud.comments.pending_delete =
                                        Some((id.clone(), parent.clone()));
                                    cx.notify();
                                    window.focus(&delete_focus, cx);
                                }
                                _ => {}
                            }
                        }
                    });
                });
                let click = activate.clone();
                let focus = row_focus.clone();
                row.on_click(move |_, window, app| click(window, app))
                    .on_key_down(move |event, window, app| {
                        if focus.is_focused(window)
                            && !event.is_held
                            && !event.keystroke.modifiers.modified()
                            && matches!(event.keystroke.key.as_str(), "enter" | "space")
                        {
                            window.prevent_default();
                            app.stop_propagation();
                            activate(window, app);
                        }
                    })
            }));
        }
        let dismiss = menu.clone();
        toolbar.child(
            menu_popover(
                bounds,
                OverlayPlacement::End,
                panel,
                panel_focus,
                move |window, app| {
                    close_menu(&dismiss, window, app);
                },
            )
            .on_missing_trigger(move |window, app| {
                let menu = menu.clone();
                window.defer(app, move |_, app| {
                    menu.update(app, |state, cx| {
                        if state.open {
                            state.open = false;
                            cx.notify();
                        }
                    });
                });
            }),
        )
    }
}

fn close_menu(menu: &Entity<Menu>, window: &mut Window, app: &mut App) {
    let trigger = menu.update(app, |state, _| {
        state.open = false;
        state.trigger.clone()
    });
    window.focus(&trigger, app);
    window.refresh();
}

fn icon_button(
    id: (&'static str, u64),
    glyph: icons::IconDef,
    palette: DesktopPalette,
    enabled: bool,
) -> ui::Stateful<ui::Div> {
    button(id, "", palette, enabled)
        .min_h(px(24.0))
        .size(px(24.0))
        .px(px(0.0))
        .rounded(px(4.0))
        .bg(palette.hover_overlay)
        .child(
            svg()
                .data(glyph.svg.as_bytes())
                .size(px(16.0))
                .text_color(palette.text_secondary),
        )
}

fn comment_link(origin: &str, workspace: &str, doc: &str, entry: &CommentEntry) -> String {
    let mode = entry.content["mode"]
        .as_str()
        .filter(|mode| matches!(*mode, "page" | "edgeless"));
    let empty: &[&str] = &[];
    let mut url =
        playground::BlockLink::document_url(origin, workspace, doc, mode, empty, empty, false);
    url.push_str(if mode.is_some() {
        "&commentId="
    } else {
        "?commentId="
    });
    for byte in entry.id.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            url.push(char::from(byte));
        } else {
            let _ = write!(url, "%{byte:02X}");
        }
    }
    url
}
