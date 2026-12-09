//! Bottom sheet extension slot for mobile contributions, integrated with the shell's
//! `MobileSheet` presentation and `MobileBackCoordinator` back stack.

use std::{cell::RefCell, rc::Rc};

use ui::{AnyView, App, Context, WeakEntity};

use super::{DocScope, LiveEditorState};
use crate::{MobileSheet, MobileShellView, strings::MobileLocale};

/// A contributed bottom sheet registered with the mobile shell.
#[derive(Clone)]
pub struct ContributedSheet {
    /// Starts with [`super::CONTRIBUTED_ID_PREFIX`] and is unique among contributed sheets.
    pub id: &'static str,
    pub title: &'static str,
    /// Optional localized title. `None` shows `title` in every language.
    pub title_in: Option<fn(MobileLocale) -> &'static str>,
    /// Whether the sheet hosts text input (keeps shell text focus routing active while open).
    pub takes_text: bool,
    /// Optional visibility predicate for the current scope. `None` shows it for every scope.
    pub visible: Option<Rc<dyn Fn(&DocScope, &App) -> bool>>,
    /// Builds the sheet content view when the sheet opens.
    pub build: Rc<dyn Fn(&DocScope, &SheetHandle, &mut App) -> AnyView>,
}

impl ContributedSheet {
    pub fn title(&self, locale: MobileLocale) -> &'static str {
        self.title_in.map_or(self.title, |f| f(locale))
    }

    pub(crate) fn shows(&self, scope: &DocScope, cx: &App) -> bool {
        self.visible
            .as_ref()
            .is_none_or(|visible| visible(scope, cx))
    }
}

/// Active (or closing-animation) instance of a contributed bottom sheet.
pub(crate) struct ActiveContributedSheet {
    pub(crate) id: &'static str,
    pub(crate) title: &'static str,
    pub(crate) title_in: Option<fn(MobileLocale) -> &'static str>,
    pub(crate) takes_text: bool,
    pub(crate) view: AnyView,
    pub(crate) on_sub_overlay_cancel: Option<Rc<dyn Fn(&mut App)>>,
}

impl ActiveContributedSheet {
    pub(crate) fn title(&self, locale: MobileLocale) -> &'static str {
        self.title_in.map_or(self.title, |f| f(locale))
    }
}

/// Handle for opening, closing, and coordinating contributed bottom sheets with the shell's
/// back stack (`IME -> sub-picker -> Sheet -> Editor`).
#[derive(Clone)]
pub struct SheetHandle {
    shell: WeakEntity<MobileShellView>,
    live: Rc<RefCell<LiveEditorState>>,
}

impl SheetHandle {
    pub(super) fn new(
        shell: WeakEntity<MobileShellView>,
        live: Rc<RefCell<LiveEditorState>>,
    ) -> Self {
        Self { shell, live }
    }

    fn ready(&self) -> Option<ui::Entity<MobileShellView>> {
        if self.live.borrow().rendering.get() {
            return None;
        }
        self.shell.upgrade()
    }

    /// Open the registered contributed bottom sheet `id` for the current shell scope.
    ///
    /// Returns `false` with no side effects while rendering, if `id` is not registered or not
    /// visible for the current scope.
    pub fn open_bottom_sheet(&self, id: &str, cx: &mut App) -> bool {
        let Some(entity) = self.ready() else {
            return false;
        };
        let (sheet, scope) = {
            let shell = entity.read(cx);
            let Some(sheet) = shell.contributions.sheet(id).cloned() else {
                return false;
            };
            let doc_id = shell.state.page_doc_id().unwrap_or("");
            (sheet, shell.doc_scope(doc_id))
        };
        if !sheet.shows(&scope, cx) {
            return false;
        }
        let view = (sheet.build)(&scope, self, cx);
        entity.update(cx, |shell, cx| {
            if shell.contributions.sheet(sheet.id).is_none() {
                return false;
            }
            let now_ms = shell.now_ms(cx);
            shell.state.contrib_sub_overlay_active = false;
            let resolved_title = sheet.title(shell.state.locale());
            shell.state.contrib_sheet_title = Some(resolved_title);
            shell.contributions.active_sheet = Some(ActiveContributedSheet {
                id: sheet.id,
                title: sheet.title,
                title_in: sheet.title_in,
                takes_text: sheet.takes_text,
                view,
                on_sub_overlay_cancel: None,
            });
            shell
                .state
                .open_sheet_from(MobileSheet::Contributed, None, now_ms);
            cx.notify();
            true
        })
    }

    /// Close the currently open contributed bottom sheet, returning `true` if one was open.
    pub fn close_bottom_sheet(&self, cx: &mut App) -> bool {
        let Some(entity) = self.ready() else {
            return false;
        };
        entity.update(cx, |shell, cx| {
            if shell.state.active_sheet != MobileSheet::Contributed {
                return false;
            }
            let now_ms = shell.now_ms(cx);
            shell.state.contrib_sub_overlay_active = false;
            if let Some(active) = shell.contributions.active_sheet.as_mut() {
                active.on_sub_overlay_cancel = None;
            }
            shell.state.close_sheet(now_ms);
            cx.notify();
            true
        })
    }

    /// Whether the contributed bottom sheet `id` is currently open.
    pub fn is_open(&self, id: &str, cx: &App) -> bool {
        let Some(entity) = self.shell.upgrade() else {
            return false;
        };
        let shell = entity.read(cx);
        shell.state.active_sheet == MobileSheet::Contributed
            && shell
                .contributions
                .active_sheet
                .as_ref()
                .is_some_and(|active| active.id == id)
    }

    /// ID of the currently open contributed bottom sheet, if any.
    pub fn active_sheet_id(&self, cx: &App) -> Option<&'static str> {
        let entity = self.shell.upgrade()?;
        let shell = entity.read(cx);
        (shell.state.active_sheet == MobileSheet::Contributed)
            .then(|| shell.contributions.active_sheet.as_ref().map(|s| s.id))
            .flatten()
    }

    /// Mark whether a sub-picker or secondary overlay is open inside the active contributed
    /// sheet. When active, the next back gesture cancels the sub-picker (invoking `on_cancel`)
    /// before closing the sheet itself.
    pub fn set_sub_overlay(
        &self,
        active: bool,
        on_cancel: Option<Rc<dyn Fn(&mut App)>>,
        cx: &mut App,
    ) {
        let Some(entity) = self.ready() else {
            return;
        };
        entity.update(cx, |shell, cx| {
            if shell.state.active_sheet != MobileSheet::Contributed {
                return;
            }
            shell.state.contrib_sub_overlay_active = active;
            if let Some(sheet) = shell.contributions.active_sheet.as_mut() {
                sheet.on_sub_overlay_cancel = if active { on_cancel } else { None };
            }
            cx.notify();
        });
    }
}

impl MobileShellView {
    /// Notify the active contributed sheet if a back gesture cancelled its sub-overlay, and drop
    /// cached sheet views once the close transition finishes.
    pub(crate) fn sync_contributed_sheet(&mut self, cx: &mut Context<Self>) {
        if self.state.contrib_sub_overlay_cancelled {
            self.state.contrib_sub_overlay_cancelled = false;
            if let Some(cb) = self
                .contributions
                .active_sheet
                .as_mut()
                .and_then(|sheet| sheet.on_sub_overlay_cancel.take())
            {
                cx.defer(move |cx| cb(cx));
            }
        }
        if self.state.active_sheet != MobileSheet::Contributed
            && self.state.closing_sheet != Some(MobileSheet::Contributed)
        {
            self.contributions.active_sheet = None;
            self.state.contrib_sub_overlay_active = false;
            self.state.contrib_sheet_title = None;
        } else if let Some(active) = self.contributions.active_sheet.as_ref() {
            self.state.contrib_sheet_title = Some(active.title(self.state.locale()));
        }
    }

    /// Title of the active or closing contributed bottom sheet.
    pub(crate) fn contributed_sheet_title(&self) -> &'static str {
        self.contributions
            .active_sheet
            .as_ref()
            .map_or("", |sheet| sheet.title(self.state.locale()))
    }

    /// Whether the active contributed bottom sheet hosts text input.
    pub(crate) fn contributed_sheet_takes_text(&self) -> bool {
        self.state.active_sheet == MobileSheet::Contributed
            && self
                .contributions
                .active_sheet
                .as_ref()
                .is_some_and(|sheet| sheet.takes_text)
    }

    /// Cloned view of the active or closing contributed bottom sheet.
    pub(crate) fn contributed_sheet_view(&self) -> Option<AnyView> {
        self.contributions
            .active_sheet
            .as_ref()
            .map(|sheet| sheet.view.clone())
    }
}
