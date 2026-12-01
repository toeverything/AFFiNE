use super::{Dismiss, IconPicker, Pick, Popup, anchored_picker};
use crate::{
    DesktopPalette,
    doc_store::{DesktopDocStore, ExplorerIconKind},
    motion::anchored_overlay::AnchoredOverlay,
    workbench::DesktopShellView,
};
use affine_i18n::Key;
use std::rc::Rc;
use ui::{
    App, AppContext, Context, Entity, FocusHandle, InteractiveElement, IntoElement, ParentElement,
    Pixels, Point, StatefulInteractiveElement, Styled, Window, div, px,
};
use ui_i18n::Locale;
use ui_tokens::icons;

const SIDEBAR_PREFIX: &str = "desktop.sidebar.icon_picker";

#[derive(Clone, Debug)]
pub(crate) struct SidebarIconPicker {
    picker: Entity<IconPicker>,
    position: Point<Pixels>,
    workspace: String,
    kind: ExplorerIconKind,
    id: String,
    previous: Rc<Previous>,
}

#[derive(Debug)]
struct Previous {
    popup: Option<Popup>,
    focus: Option<FocusHandle>,
}

impl SidebarIconPicker {
    pub(super) fn open(
        shell: &mut DesktopShellView,
        (kind, id): (ExplorerIconKind, &str),
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<DesktopShellView>,
    ) {
        if shell.is_workspace_readonly() || !icon_target_exists(&shell.state.store, kind, id) {
            return;
        }
        let workspace = shell.state.store.active_workspace().id.clone();
        let previous = Rc::new(Previous {
            popup: shell.state.sidebar.popup.take(),
            focus: window.focused(cx),
        });
        let weak = cx.weak_entity();
        let dismissal = previous.clone();
        let dismiss: Dismiss = Rc::new(move |window, app| {
            let _ = weak.update(app, |shell, cx| {
                if let Some(active) = Self::active(shell, &dismissal) {
                    active.restore(shell, window, cx);
                }
            });
        });
        let target = previous.clone();
        let weak = cx.weak_entity();
        let pick: Pick = Rc::new(move |icon, window, app| {
            let _ = weak.update(app, |shell, cx| {
                let Some(active) = Self::active(shell, &target) else {
                    return;
                };
                if shell.state.store.active_workspace().id == active.workspace
                    && !shell.is_workspace_readonly()
                    && icon_target_exists(&shell.state.store, active.kind, &active.id)
                {
                    IconPicker::remember(icon.as_ref(), cx);
                    if shell
                        .state
                        .store
                        .set_explorer_icon(active.kind, &active.id, icon.as_ref())
                    {
                        shell.flush_persistence();
                    }
                }
                active.restore(shell, window, cx);
            });
        });
        let focus = cx.focus_handle();
        let palette = crate::palette_for(shell.state.theme);
        let current = shell.state.store.explorer_icon(kind, id);
        let picker = cx.new(|_| {
            IconPicker::new(
                focus.clone(),
                shell,
                current,
                palette,
                SIDEBAR_PREFIX,
                (pick, dismiss),
            )
        });
        shell.state.sidebar.popup = Some(Popup::Icon(Self {
            picker,
            position,
            workspace,
            kind,
            id: id.to_owned(),
            previous,
        }));
        window.focus(&focus, cx);
        cx.notify();
    }

    #[cfg(test)]
    pub(super) fn pick_for_test(&self, app: &App) -> Pick {
        self.picker.read(app).pick.clone()
    }

    fn active(shell: &DesktopShellView, previous: &Rc<Previous>) -> Option<Self> {
        match &shell.state.sidebar.popup {
            Some(Popup::Icon(active)) if Rc::ptr_eq(&active.previous, previous) => {
                Some(active.clone())
            }
            _ => None,
        }
    }

    fn restore(
        &self,
        shell: &mut DesktopShellView,
        window: &mut Window,
        cx: &mut Context<DesktopShellView>,
    ) {
        if shell.state.store.active_workspace().id != self.workspace
            || shell.is_workspace_readonly()
        {
            shell.state.sidebar.dismiss_popups();
            cx.notify();
            return;
        }
        shell.state.sidebar.popup = self.previous.popup.clone();
        if let Some(focus) = &self.previous.focus {
            window.focus(focus, cx);
        } else {
            window.blur(cx);
        }
        cx.notify();
    }

    pub(crate) fn take_unfocused_escape(
        shell: &mut DesktopShellView,
        window: &mut Window,
        cx: &mut Context<DesktopShellView>,
    ) -> bool {
        let Some(Popup::Icon(active)) = &shell.state.sidebar.popup else {
            return false;
        };
        let active = active.clone();
        if active.picker.read(cx).focus.contains_focused(window, cx) {
            return false;
        }
        let closed = active.picker.update(cx, |picker, cx| {
            let closed = picker.close_palette();
            if closed {
                cx.notify();
            }
            closed
        });
        if !closed {
            active.restore(shell, window, cx);
        }
        true
    }

    pub(in crate::sidebar) fn render(
        &self,
        store: &DesktopDocStore,
        theme: ui_tokens::ThemeMode,
        language: &str,
        palette: DesktopPalette,
        app: &mut App,
    ) -> Option<AnchoredOverlay> {
        if store.active_workspace().id != self.workspace
            || !icon_target_exists(store, self.kind, &self.id)
        {
            return None;
        }
        IconPicker::sync(
            &self.picker,
            theme,
            language,
            palette,
            store.explorer_icon(self.kind, &self.id),
            app,
        );
        Some(anchored_picker(
            SIDEBAR_PREFIX,
            self.position,
            self.picker.clone(),
            app,
        ))
    }
}

fn icon_target_exists(store: &DesktopDocStore, kind: ExplorerIconKind, id: &str) -> bool {
    match kind {
        ExplorerIconKind::Doc => store.get_doc(id).is_some_and(|doc| !doc.meta.trashed),
        ExplorerIconKind::Folder => store.views().folders.name(id).is_some(),
        ExplorerIconKind::Tag => store.views().tag(id).is_some(),
        ExplorerIconKind::Collection => store.collections.iter().any(|item| item.id == id),
    }
}

pub(in crate::sidebar) fn rename_icon_button(
    (kind, id): (ExplorerIconKind, &str),
    store: &DesktopDocStore,
    language: &str,
    palette: DesktopPalette,
    cx: &super::ShellRenderCx<'_>,
) -> impl IntoElement {
    let locale = Locale::parse(language);
    let current = store.explorer_icon(kind, id);
    let id = id.to_owned();
    div()
        .id("desktop.sidebar.rename_icon")
        .snapshot(
            ui::snap_id!("desktop.sidebar.rename_icon"),
            Some(ui::snap_id!("desktop.sidebar.rename_menu")),
        )
        .snapshot_text(Key::DocPageHeaderAddIcon.t(locale))
        .size(px(30.0))
        .flex_shrink(0.0)
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(4.0))
        .cursor_pointer()
        .hover(move |s| s.bg(palette.bg_hover))
        .child(
            crate::workbench::page_header::doc_icon::doc_icon_or_palette(
                current.as_ref(),
                icons::SMILE_SOLID.svg.as_bytes(),
                24.0,
                18.0,
                palette,
            ),
        )
        .on_click(cx.listener(move |shell, _, window, cx| {
            let position = window.mouse_position();
            SidebarIconPicker::open(shell, (kind, &id), position, window, cx);
            cx.stop_propagation();
        }))
}
