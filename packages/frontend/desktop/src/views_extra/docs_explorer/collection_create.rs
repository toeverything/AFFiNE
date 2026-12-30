//! Confirm creation before adding a document to the current collection.

use std::rc::Rc;

use affine_i18n::Key;
use affine_store::directory::DocMode;
use ui::{
    AnyElement, App, ClickEvent, Div, ElementId, Entity, FocusHandle, InteractiveElement,
    KeyDownEvent, ParentElement, SnapshotId, Stateful, StatefulInteractiveElement, Styled, Window,
    div, px, svg,
};
use ui_tokens::ThemeMode;

use super::Controls;
use crate::{
    DesktopPalette, PLUS_ICON_SVG,
    confirm_modal::{
        ConfirmAction, ConfirmFocus, ConfirmIds, ConfirmKey, ConfirmModal, OverlayScroll,
        confirm_key, float_confirm,
    },
    split_view::DesktopRoute,
    views_extra::register_explorer_modal,
};

pub(super) struct CollectionCreate {
    pending: Option<(String, DocMode)>,
    focus: FocusHandle,
    buttons: ConfirmFocus,
    scroll: OverlayScroll,
}

impl CollectionCreate {
    pub(super) fn is_open(&self) -> bool {
        self.pending.is_some()
    }

    pub(super) fn keyed(
        location: &super::PaneLocation,
        window: &mut Window,
        app: &mut App,
    ) -> Entity<Self> {
        window.use_keyed_state(
            location.key("desktop.explorer.collection_create"),
            app,
            |_, cx| Self {
                pending: None,
                focus: cx.focus_handle(),
                buttons: ConfirmFocus::new(cx),
                scroll: OverlayScroll::default(),
            },
        )
    }

    fn open(controls: &Controls, id: String, mode: DocMode, window: &mut Window, app: &mut App) {
        let prompt = &controls.collection_create;
        let focus = prompt.update(app, |prompt, cx| {
            prompt.pending = Some((id, mode));
            prompt.scroll = OverlayScroll::default();
            cx.notify();
            prompt.buttons.initial(true).clone()
        });
        let (weak, location) = (prompt.downgrade(), controls.location.clone());
        register_explorer_modal(
            &controls.shell,
            prompt.entity_id(),
            move |shell, app| {
                weak.upgrade()?.read(app).pending.as_ref()?;
                Some(location.pane_index(shell).is_some())
            },
            app,
        );
        window.focus(&focus, app);
    }
}

impl Controls {
    pub(super) fn new_doc(
        &self,
        mode: Option<DocMode>,
    ) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
        let collection = match &self.location.route {
            DesktopRoute::Collection(id) => Some(id.clone()),
            _ => None,
        };
        self.create_doc(collection, mode)
    }

    pub(super) fn create_doc(
        &self,
        collection: Option<String>,
        mode: Option<DocMode>,
    ) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
        let this = self.clone();
        move |_, window, app| {
            app.stop_propagation();
            this.state.update(app, |state, cx| {
                state.popup = None;
                cx.notify();
            });
            let shell = this.shell.read(app);
            if shell.is_workspace_readonly() {
                return;
            }
            let mode =
                mode.unwrap_or_else(|| crate::settings_modal::new_doc_default_mode(&shell.state));
            if let Some(id) = &collection {
                if this.location.pane_index(shell).is_some() {
                    CollectionCreate::open(&this, id.clone(), mode, window, app);
                }
                return;
            }
            this.shell.update(app, |shell, cx| {
                let Some(index) = this.location.pane_index(shell) else {
                    return;
                };
                shell.sync_editors(cx);
                shell.state.split.focus_pane(index);
                shell.state.create_new_doc(mode);
                cx.notify();
            });
        }
    }

    pub(super) fn new_doc_with_tag(
        &self,
        tag_id: String,
    ) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
        let this = self.clone();
        move |_, _, app| {
            app.stop_propagation();
            this.state.update(app, |state, cx| {
                state.popup = None;
                cx.notify();
            });
            this.shell.update(app, |shell, cx| {
                if shell.is_workspace_readonly() {
                    return;
                }
                let Some(index) = this.location.pane_index(shell) else {
                    return;
                };
                let mode = crate::settings_modal::new_doc_default_mode(&shell.state);
                shell.sync_editors(cx);
                shell.state.split.focus_pane(index);
                let doc_id = shell.state.create_new_doc(mode);
                super::update_tag(&mut shell.state, &doc_id, &tag_id, true);
                cx.notify();
            });
        }
    }
}

fn finish(
    controls: &Controls,
    prompt: &Entity<CollectionCreate>,
    accepted: bool,
    window: &mut Window,
    app: &mut App,
) {
    let mode = prompt.update(app, |prompt, cx| {
        cx.notify();
        prompt.pending.take()
    });
    window.focus(&controls.focus, app);
    let (true, Some((collection_id, mode))) = (accepted, mode) else {
        return;
    };
    controls.shell.update(app, |shell, cx| {
        let Some(index) = controls.location.pane_index(shell) else {
            return;
        };
        if shell.is_workspace_readonly() {
            return;
        }
        shell.sync_editors(cx);
        shell.state.split.focus_pane(index);
        let id = shell.state.create_new_doc(mode);
        if id.is_empty() {
            return;
        }
        if shell
            .state
            .store
            .add_doc_to_collection(&collection_id, &id)
            .is_err()
        {
            shell.state.trash_doc(&id);
            shell
                .state
                .navigate_active_pane(controls.location.route.clone());
        }
        shell.flush_persistence();
        cx.notify();
    });
}

pub(super) fn add_doc_button(
    id: impl Into<ElementId>,
    snapshot: SnapshotId,
    controls: &Controls,
    collection_id: &str,
    palette: DesktopPalette,
) -> Stateful<Div> {
    div()
        .id(id)
        .snapshot(snapshot, Some(ui::snap_id!("desktop.workbench")))
        .size(px(24.0))
        .flex()
        .flex_shrink(0.0)
        .items_center()
        .justify_center()
        .rounded(px(4.0))
        .tab_stop(true)
        .cursor_pointer()
        .hover(move |style| style.bg(palette.hover_overlay))
        .on_click(controls.create_doc(Some(collection_id.to_owned()), None))
        .child(
            svg()
                .data(PLUS_ICON_SVG)
                .size(px(16.0))
                .text_color(palette.text_secondary),
        )
}

pub(super) fn render(
    controls: &Controls,
    (palette, theme, writable): (DesktopPalette, ThemeMode, bool),
    window: &Window,
    app: &App,
) -> Option<AnyElement> {
    let prompt = &controls.collection_create;
    let state = prompt.read(app);
    state.pending.as_ref()?;
    let action = |accepted| -> ConfirmAction {
        let (controls, prompt) = (controls.clone(), prompt.clone());
        Rc::new(move |window, app| finish(&controls, &prompt, accepted, window, app))
    };
    let dismiss = action(false);
    let accept = action(true);
    let keys = {
        let (dismiss, accept, buttons) = (dismiss.clone(), accept.clone(), state.buttons.clone());
        move |event: &KeyDownEvent, window: &mut Window, app: &mut App| match confirm_key(
            &buttons, writable, event, window, app,
        ) {
            Some(ConfirmKey::Dismiss) => dismiss(window, app),
            Some(ConfirmKey::Confirm) => accept(window, app),
            None => {}
        }
    };
    let viewport = window.viewport_size();
    let language = &controls.shell.read(app).state.display_language;
    let locale = controls.shell.read(app).state.locale();
    let card = ConfirmModal {
        ids: ConfirmIds {
            dialog: "desktop.explorer.collection_create",
            close: "desktop.explorer.collection_create.close",
            cancel: "desktop.explorer.collection_create.cancel",
            confirm: "desktop.explorer.collection_create.confirm",
            close_icon: ui::snap_id!("desktop.explorer.collection_create.close.icon"),
            title: ui::snap_id!("desktop.explorer.collection_create.title"),
            body: ui::snap_id!("desktop.explorer.collection_create.body"),
            description: ui::snap_id!("desktop.explorer.collection_create.description"),
        },
        title: Key::ShellWorkbenchCollectionAddDocTitle.t(locale).into(),
        description: Key::ShellWorkbenchCollectionAddDocDesc.t(locale).into(),
        confirm_label: Key::ShellWorkbenchConfirm.t(locale).into(),
        language,
        writable,
        focus: &state.buttons,
        scroll: &state.scroll,
        entity: controls.shell.entity_id(),
        viewport: (viewport.width.into(), viewport.height.into()),
        theme,
        palette,
        dismiss: dismiss.clone(),
        confirm: accept,
    }
    .render_primary(Key::ShellWorkbenchCancel.t(locale), Some(window));
    let layer = div()
        .id("desktop.explorer.collection_create.layer")
        .track_focus(&state.focus)
        .capture_key_down(keys);
    Some(float_confirm(
        layer,
        "desktop.explorer.collection_create.backdrop",
        card,
        (palette, viewport),
        (&dismiss, false),
    ))
}
