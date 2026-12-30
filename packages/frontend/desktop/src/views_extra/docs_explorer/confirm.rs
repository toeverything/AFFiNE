//! The `Delete doc?` confirmation that every document `Move to trash` entry opens.

use std::rc::Rc;

use affine_i18n::Key;
use ui::{
    AnyElement, App, ElementId, Entity, FocusHandle, Focusable as _, InteractiveElement,
    KeyDownEvent, Window, div,
};
use ui_i18n::Locale;
use ui_tokens::ThemeMode;

use crate::{
    DesktopPalette,
    confirm_modal::{
        ConfirmAction, ConfirmFocus, ConfirmIds, ConfirmKey, ConfirmModal, OverlayScroll,
        confirm_key, float_confirm,
    },
    views_extra::register_explorer_modal,
    workbench::DesktopShellView,
};

/// Documents that wait for the user to confirm `Move to trash`.
pub(in crate::views_extra) struct TrashPrompt {
    ids: Vec<String>,
    from_selection: bool,
    /// Holds the focus when a press inside the card leaves every button.
    focus: FocusHandle,
    buttons: ConfirmFocus,
    scroll: OverlayScroll,
    /// Takes the focus back when the confirmation closes. Without it the shell takes it.
    opener: Option<FocusHandle>,
}

impl TrashPrompt {
    pub(in crate::views_extra) fn keyed(
        key: impl Into<ElementId>,
        window: &mut Window,
        app: &mut App,
    ) -> Entity<Self> {
        window.use_keyed_state(key, app, |_, cx| Self {
            ids: Vec::new(),
            from_selection: false,
            focus: cx.focus_handle(),
            buttons: ConfirmFocus::new(cx),
            scroll: OverlayScroll::default(),
            opener: None,
        })
    }

    /// Opens the confirmation with the focus on `Delete`, or on `Cancel` in a read-only workspace.
    pub(in crate::views_extra) fn open(
        prompt: &Entity<Self>,
        ids: Vec<String>,
        opener: Option<FocusHandle>,
        window: &mut Window,
        app: &mut App,
    ) {
        Self::open_for(prompt, (ids, false), opener, window, app);
    }

    pub(super) fn selection_count(&self) -> Option<usize> {
        self.from_selection.then_some(self.ids.len())
    }

    pub(super) fn is_open(&self) -> bool {
        !self.ids.is_empty()
    }

    pub(super) fn open_for(
        prompt: &Entity<Self>,
        (ids, from_selection): (Vec<String>, bool),
        opener: Option<FocusHandle>,
        window: &mut Window,
        app: &mut App,
    ) {
        if ids.is_empty() {
            return;
        }
        let shell = window.root::<DesktopShellView>().flatten();
        let writable = shell
            .as_ref()
            .is_some_and(|shell| !shell.read(app).is_workspace_readonly());
        let focus = prompt.update(app, |prompt, cx| {
            prompt.ids = ids;
            prompt.from_selection = from_selection;
            prompt.opener = opener;
            prompt.scroll = OverlayScroll::default();
            cx.notify();
            prompt.buttons.initial(writable).clone()
        });
        if let Some(shell) = shell {
            let workspace = shell.read(app).state.store.active_workspace().id.clone();
            let weak = prompt.downgrade();
            register_explorer_modal(
                &shell,
                prompt.entity_id(),
                move |shell, app| {
                    let open = !weak.upgrade()?.read(app).ids.is_empty();
                    open.then(|| shell.state.store.active_workspace().id == workspace)
                },
                app,
            );
        }
        window.focus(&focus, app);
    }
}

fn close(
    prompt: &Entity<TrashPrompt>,
    shell: &Entity<DesktopShellView>,
    window: &mut Window,
    app: &mut App,
) {
    let opener = prompt.update(app, |prompt, cx| {
        prompt.ids.clear();
        cx.notify();
        prompt.opener.take()
    });
    let focus = opener.unwrap_or_else(|| shell.read(app).focus_handle(app));
    window.focus(&focus, app);
}

type OnTrashed = Rc<dyn Fn(&[String], &mut App)>;

fn confirm(
    prompt: &Entity<TrashPrompt>,
    shell: &Entity<DesktopShellView>,
    on_trashed: &OnTrashed,
    window: &mut Window,
    app: &mut App,
) {
    if shell.read(app).is_workspace_readonly() {
        return;
    }
    let ids = prompt.read(app).ids.clone();
    let trashed: Vec<String> = shell.update(app, |shell, cx| {
        shell.sync_editors(cx);
        let trashed = ids
            .into_iter()
            .filter(|id| shell.state.trash_doc(id))
            .collect();
        cx.notify();
        trashed
    });
    close(prompt, shell, window, app);
    on_trashed(&trashed, app);
}

fn trap_keys(
    prompt: &Entity<TrashPrompt>,
    shell: &Entity<DesktopShellView>,
    on_trashed: &OnTrashed,
    event: &KeyDownEvent,
    window: &mut Window,
    app: &mut App,
) {
    let writable = !shell.read(app).is_workspace_readonly();
    let buttons = prompt.read(app).buttons.clone();
    match confirm_key(&buttons, writable, event, window, app) {
        Some(ConfirmKey::Dismiss) => close(prompt, shell, window, app),
        Some(ConfirmKey::Confirm) => confirm(prompt, shell, on_trashed, window, app),
        None => {}
    }
}

/// Render the open confirmation over the whole window. `on_trashed` receives the documents that
/// moved to Trash.
pub(in crate::views_extra) fn render_trash_prompt(
    prompt: &Entity<TrashPrompt>,
    shell: &Entity<DesktopShellView>,
    (palette, theme): (DesktopPalette, ThemeMode),
    window: &Window,
    app: &App,
    on_trashed: impl Fn(&[String], &mut App) + 'static,
) -> Option<AnyElement> {
    let language = &shell.read(app).state.display_language;
    let locale = Locale::parse(language);
    let state = prompt.read(app);
    let (title, description) = match state.ids.as_slice() {
        [] => return None,
        [id] => (
            Key::ShellWorkbenchDeleteDocTitle.t(locale).to_string(),
            affine_i18n::shell_delete_doc_description(
                locale,
                &&shell
                    .read(app)
                    .state
                    .route_title(&crate::split_view::DesktopRoute::Doc(id.clone())),
            ),
        ),
        ids => (
            affine_i18n::shell_delete_docs_title(locale, &ids.len()),
            affine_i18n::shell_delete_docs_description(locale, &ids.len()),
        ),
    };
    let on_trashed: OnTrashed = Rc::new(on_trashed);
    let dismiss: ConfirmAction = {
        let (prompt, shell) = (prompt.clone(), shell.clone());
        Rc::new(move |window, app| close(&prompt, &shell, window, app))
    };
    let accept: ConfirmAction = {
        let (prompt, shell, on_trashed) = (prompt.clone(), shell.clone(), on_trashed.clone());
        Rc::new(move |window, app| confirm(&prompt, &shell, &on_trashed, window, app))
    };
    let keys = {
        let (prompt, shell) = (prompt.clone(), shell.clone());
        move |event: &KeyDownEvent, window: &mut Window, app: &mut App| {
            trap_keys(&prompt, &shell, &on_trashed, event, window, app);
        }
    };
    let viewport = window.viewport_size();
    let card = ConfirmModal {
        ids: ConfirmIds {
            dialog: "desktop.trash_prompt",
            close: "desktop.trash_prompt.close",
            cancel: "desktop.trash_prompt.cancel",
            confirm: "desktop.trash_prompt.confirm",
            close_icon: ui::snap_id!("desktop.trash_prompt.close.icon"),
            title: ui::snap_id!("desktop.trash_prompt.title"),
            body: ui::snap_id!("desktop.trash_prompt.body"),
            description: ui::snap_id!("desktop.trash_prompt.description"),
        },
        title: title.into(),
        description: description.into(),
        confirm_label: Key::ShellWorkbenchDelete.t(locale).into(),
        language,
        writable: !shell.read(app).is_workspace_readonly(),
        focus: &state.buttons,
        scroll: &state.scroll,
        entity: shell.entity_id(),
        viewport: (viewport.width.into(), viewport.height.into()),
        theme,
        palette,
        dismiss: dismiss.clone(),
        confirm: accept,
    }
    .render(Some(window));
    let layer = div()
        .id("desktop.trash_prompt.layer")
        .track_focus(&state.focus)
        .capture_key_down(keys);
    Some(float_confirm(
        layer,
        "desktop.trash_prompt.backdrop",
        card,
        (palette, viewport),
        (&dismiss, false),
    ))
}
