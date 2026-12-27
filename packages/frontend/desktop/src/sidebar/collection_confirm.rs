use std::rc::Rc;

use affine_i18n::Key;
use affine_store::workspace_db::{FavoriteKind, FavoriteRef};
use ui::{
    AnyElement, App, Context, Entity, FocusHandle, InteractiveElement, KeyDownEvent, Window, div,
};
use ui_i18n::Locale;

use super::{Popup, TreeTarget, close_drawer};
use crate::{
    DesktopPalette,
    confirm_modal::{
        ConfirmAction, ConfirmFocus, ConfirmIds, ConfirmKey, ConfirmModal, OverlayScroll,
        confirm_key, float_confirm,
    },
    sidebar_tree::{FavoriteExpansion, TreeGroup},
    split_view::DesktopRoute,
    workbench::DesktopShellView,
};

pub(super) struct CollectionConfirm {
    collection: String,
    workspace: String,
    return_focus: Option<FocusHandle>,
    focus: ConfirmFocus,
    scroll: OverlayScroll,
    failed: bool,
    pending_doc: Option<String>,
}

impl CollectionConfirm {
    pub(super) fn open(
        collection: &str,
        shell: &DesktopShellView,
        window: &mut Window,
        cx: &mut Context<DesktopShellView>,
    ) -> Entity<Self> {
        use ui::AppContext as _;

        let focus = ConfirmFocus::new(cx);
        let return_focus = window.focused(cx);
        window.focus(focus.initial(true), cx);
        let workspace = shell.state.store.active_workspace().id.clone();
        cx.new(|_| Self {
            collection: collection.to_owned(),
            workspace,
            focus,
            return_focus,
            scroll: OverlayScroll::default(),
            failed: false,
            pending_doc: None,
        })
    }

    pub(super) fn render(
        prompt: &Entity<Self>,
        shell: &Entity<DesktopShellView>,
        palette: DesktopPalette,
        window: &Window,
        app: &App,
    ) -> AnyElement {
        let state = prompt.read(app);
        let view = shell.read(app);
        let writable = !view.is_workspace_readonly();
        let language = &view.state.display_language;
        let locale = Locale::parse(language);
        let action = |accepted: bool| -> ConfirmAction {
            let (shell, prompt) = (shell.clone(), prompt.clone());
            Rc::new(move |window, app| {
                shell.update(app, |shell, cx| {
                    resolve(shell, &prompt, accepted, window, cx)
                });
            })
        };
        let dismiss = action(false);
        let confirm = action(true);
        let description = if state.failed {
            Key::DesktopMenuCollectionCreateFailed.t(locale)
        } else {
            Key::ShellWorkbenchCollectionAddDocDesc.t(locale)
        };
        let viewport = window.viewport_size();
        let card = ConfirmModal {
            ids: ConfirmIds {
                dialog: "desktop.sidebar.collection_create",
                close: "desktop.sidebar.collection_create.close",
                cancel: "desktop.sidebar.collection_create.cancel",
                confirm: "desktop.sidebar.collection_create.confirm",
                close_icon: ui::snap_id!("desktop.sidebar.collection_create.close.icon"),
                title: ui::snap_id!("desktop.sidebar.collection_create.title"),
                body: ui::snap_id!("desktop.sidebar.collection_create.body"),
                description: ui::snap_id!("desktop.sidebar.collection_create.description"),
            },
            title: Key::ShellWorkbenchCollectionAddDocTitle.t(locale).into(),
            description: description.into(),
            confirm_label: Key::ShellWorkbenchConfirm.t(locale).into(),
            language,
            writable,
            focus: &state.focus,
            scroll: &state.scroll,
            entity: shell.entity_id(),
            viewport: (viewport.width.into(), viewport.height.into()),
            theme: view.state.theme,
            palette,
            dismiss: dismiss.clone(),
            confirm,
        }
        .render_primary(Key::ShellWorkbenchCancel.t(locale), Some(window));
        float_confirm(
            div().id("desktop.sidebar.collection_create.layer"),
            "desktop.sidebar.collection_create.backdrop",
            card,
            (palette, viewport),
            (&dismiss, false),
        )
    }
}

pub(crate) fn capture_collection_confirm_key(
    shell: &mut DesktopShellView,
    event: &KeyDownEvent,
    window: &mut Window,
    cx: &mut Context<DesktopShellView>,
) -> bool {
    let Some(prompt) = shell.state.sidebar.confirm_modal().cloned() else {
        return false;
    };
    let focus = prompt.read(cx).focus.clone();
    match confirm_key(&focus, !shell.is_workspace_readonly(), event, window, cx) {
        Some(ConfirmKey::Dismiss) => resolve(shell, &prompt, false, window, cx),
        Some(ConfirmKey::Confirm) => resolve(shell, &prompt, true, window, cx),
        None => {}
    }
    true
}

fn resolve(
    shell: &mut DesktopShellView,
    prompt: &Entity<CollectionConfirm>,
    accepted: bool,
    window: &mut Window,
    cx: &mut Context<DesktopShellView>,
) {
    if shell.state.sidebar.confirm_modal() != Some(prompt) {
        return;
    }
    let dialog = prompt.read(cx);
    let focus = dialog.return_focus.clone();
    let accepted = accepted
        && !shell.is_workspace_readonly()
        && shell.state.store.active_workspace().id == dialog.workspace;
    if accepted {
        let collection = dialog.collection.clone();
        let pending_doc = dialog.pending_doc.clone();
        if shell.state.store.collection_record(&collection).is_none() {
            show_failure(prompt, pending_doc, cx);
            return;
        }
        shell.sync_editors(cx);
        let state = &mut shell.state;
        let pending_doc = pending_doc.filter(|id| {
            state
                .store
                .get_doc(id)
                .is_some_and(|entry| !entry.meta.trashed)
        });
        let id = pending_doc.clone().unwrap_or_else(|| {
            let mode = crate::settings_modal::new_doc_default_mode(state);
            let title = state.resolve_new_doc_title(mode);
            let now = state.next_timestamp_ms();
            state.store.create_doc(title, mode, None, now)
        });
        if id.is_empty() {
            show_failure(prompt, None, cx);
            return;
        }
        if !matches!(
            state.store.add_doc_to_collection(&collection, &id),
            Ok(true)
        ) {
            let discarded = pending_doc.is_none() && state.store.discard_new_doc(&id);
            show_failure(prompt, (!discarded).then_some(id), cx);
            shell.flush_persistence();
            return;
        }
        let theme = state
            .editor_settings
            .edgeless_default_theme
            .to_doc_property_value(state.theme);
        state.store.set_doc_edgeless_color_theme(&id, theme);
        state.open_doc_in_active_pane(&id);
        if let Some(Popup::Tree(tree)) = &state.sidebar.popup
            && let TreeTarget::Group {
                route: DesktopRoute::Collection(_),
                in_favorites,
            } = &tree.target
        {
            if *in_favorites {
                state
                    .sidebar
                    .expanded_favorites
                    .insert(FavoriteExpansion::Group(FavoriteRef::new(
                        FavoriteKind::Collection,
                        collection.as_str(),
                    )));
            } else {
                state
                    .sidebar
                    .expanded_groups
                    .insert(TreeGroup::Collection(collection));
            }
        }
        shell.flush_persistence();
    }
    shell.state.sidebar.dismiss_popups();
    window.focus(focus.as_ref().unwrap_or(&shell.focus_handle), cx);
    if accepted {
        close_drawer(&mut shell.state.sidebar, window);
    }
    cx.notify();
}

fn show_failure(
    prompt: &Entity<CollectionConfirm>,
    pending_doc: Option<String>,
    cx: &mut Context<DesktopShellView>,
) {
    prompt.update(cx, |dialog, _| {
        dialog.failed = true;
        dialog.pending_doc = pending_doc;
    });
    cx.notify();
}
