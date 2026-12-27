//! Bottom sheet extension slot for mobile contributions, integrated with the shell's
//! `MobileSheet` presentation and `MobileBackCoordinator` back stack.

use std::{cell::RefCell, fmt, rc::Rc};

use affine_client::PickedMediaInput;
use ui::{AnyElement, AnyView, App, Context, WeakEntity};

use super::{DocScope, LiveEditorState, SemanticsSlot, SheetSemantics};
use crate::{Locale, MobileSheet, MobileShellView, views::ContribFocusSync};

/// Kind of native OS media picker requested by an active contributed sheet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaPickKind {
    /// OS photo library / camera picker (wire kind `1`).
    Image,
    /// OS file / document picker (wire kind `2`).
    File,
}

impl MediaPickKind {
    #[cfg(not(target_family = "wasm"))]
    pub(crate) const fn wire_bits(self) -> u32 {
        match self {
            Self::Image => 1,
            Self::File => 2,
        }
    }
}

/// Synchronous failure when starting a native media pick from a contributed sheet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PickStartError {
    /// Another native media picker request is already pending or presented.
    Busy,
    /// Native media picking is unavailable on this host, while rendering, or for an inactive
    /// sheet handle.
    Unavailable,
}

impl fmt::Display for PickStartError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Busy => f.write_str("a native media picker request is already active"),
            Self::Unavailable => f.write_str("native media picking is unavailable"),
        }
    }
}

impl std::error::Error for PickStartError {}

/// How the mobile shell presents a [`ContributedSheet`].
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ContributedPresentation {
    #[default]
    BottomSheet,
    /// Full-bleed viewport overlay without modal backdrop, grabber, or shell header.
    /// Hides the 4-tab bar and isolates background hit-testing/a11y while keeping the
    /// underlying Page route and editor alive.
    FullScreen,
    /// Unmasked bottom dock anchored to the bottom of the viewport above safe area / IME.
    /// When `captures_input` is `false`, pointer events outside the dock pass through to
    /// the underlying editor and back navigation is not intercepted (compact banner/receipt mode).
    BottomDock { captures_input: bool },
}

impl ContributedPresentation {
    /// Whether this presentation owns input focus and intercepts platform back navigation.
    pub const fn captures_input(self) -> bool {
        match self {
            Self::BottomSheet | Self::FullScreen => true,
            Self::BottomDock { captures_input } => captures_input,
        }
    }

    /// Whether this presentation isolates background hit-testing and screen-reader landmarks.
    pub const fn isolates_background(self) -> bool {
        matches!(self, Self::BottomSheet | Self::FullScreen)
    }

    /// Whether this presentation hides the bottom 4-tab bar across all routes while active.
    pub const fn hides_tabbar(self) -> bool {
        matches!(self, Self::FullScreen)
    }

    /// Whether this presentation uses the `SWIPE_DIALOG` slide transition (`320 ms`, `0 ms` when
    /// reduce-motion is active).
    pub const fn animates_slide(self) -> bool {
        matches!(
            self,
            Self::BottomSheet
                | Self::BottomDock {
                    captures_input: true
                }
        )
    }
}

/// A contributed overlay registered with the mobile shell.
#[derive(Clone)]
pub struct ContributedSheet {
    /// Starts with [`super::CONTRIBUTED_ID_PREFIX`] and is unique among contributed sheets.
    pub id: &'static str,
    pub title: &'static str,
    /// Optional localized title. `None` shows `title` in every language.
    pub title_in: Option<fn(Locale) -> &'static str>,
    /// Whether the sheet hosts text input (keeps shell text focus routing active while open).
    pub takes_text: bool,
    /// Presentation strategy used when opening this contributed overlay.
    pub presentation: ContributedPresentation,
    /// Optional visibility predicate for the current scope. `None` shows it for every scope.
    pub visible: Option<Rc<dyn Fn(&DocScope, &App) -> bool>>,
    /// Builds the sheet content view when the sheet opens.
    pub build: Rc<dyn Fn(&DocScope, &SheetHandle, &mut App) -> AnyView>,
}

impl ContributedSheet {
    pub fn title(&self, locale: Locale) -> &'static str {
        self.title_in.map_or(self.title, |f| f(locale))
    }

    pub(crate) fn shows(&self, scope: &DocScope, cx: &App) -> bool {
        self.visible
            .as_ref()
            .is_none_or(|visible| visible(scope, cx))
    }
}

/// Active (or closing-animation) instance of a contributed overlay.
pub(crate) struct ActiveContributedSheet {
    pub(crate) id: &'static str,
    pub(crate) instance_id: u64,
    pub(crate) title: &'static str,
    pub(crate) title_in: Option<fn(Locale) -> &'static str>,
    pub(crate) takes_text: bool,
    pub(crate) presentation: ContributedPresentation,
    pub(crate) bound_local_commits: Option<u64>,
    pub(crate) last_seen_keyboard_h: Option<f32>,
    pub(crate) view: AnyView,
    pub(crate) on_sub_overlay_cancel: Option<Rc<dyn Fn(&mut App)>>,
}

impl ActiveContributedSheet {
    pub(crate) fn title(&self, locale: Locale) -> &'static str {
        self.title_in.map_or(self.title, |f| f(locale))
    }
}

/// Handle for opening, closing, and coordinating contributed bottom sheets with the shell's
/// back stack (`IME -> sub-picker -> Sheet -> Editor`).
#[derive(Clone)]
pub struct SheetHandle {
    shell: WeakEntity<MobileShellView>,
    live: Rc<RefCell<LiveEditorState>>,
    owner_instance: Option<u64>,
    semantics: Option<SemanticsSlot>,
}

impl SheetHandle {
    pub(super) fn new(
        shell: WeakEntity<MobileShellView>,
        live: Rc<RefCell<LiveEditorState>>,
    ) -> Self {
        Self {
            shell,
            live,
            owner_instance: None,
            semantics: None,
        }
    }

    fn with_owner(&self, instance_id: u64, semantics: SemanticsSlot) -> Self {
        Self {
            shell: self.shell.clone(),
            live: self.live.clone(),
            owner_instance: Some(instance_id),
            semantics: Some(semantics),
        }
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
        let (instance_id, semantics_slot) = entity.update(cx, |shell, _| {
            shell.contributions.next_sheet_instance = shell
                .contributions
                .next_sheet_instance
                .wrapping_add(1)
                .max(1);
            let slot = shell
                .contributions
                .semantics
                .get_or_insert_with(|| Rc::new(RefCell::new(None)))
                .clone();
            (shell.contributions.next_sheet_instance, slot)
        });
        let bound_handle = self.with_owner(instance_id, semantics_slot);
        let view = (sheet.build)(&scope, &bound_handle, cx);
        let reduce_motion = cx.reduce_motion();
        entity.update(cx, |shell, cx| {
            if shell.contributions.sheet(sheet.id).is_none() {
                return false;
            }
            let now_ms = shell.now_ms(cx);
            shell.state.contrib_sub_overlay_active = false;
            let resolved_title = sheet.title(shell.state.locale());
            shell.state.contrib_sheet_title = Some(resolved_title);
            let presentation = sheet.presentation;
            let bound_doc_id = (!scope.doc_id.is_empty()).then(|| scope.doc_id.clone());
            let bound_local_commits = (!presentation.captures_input())
                .then(|| {
                    shell
                        .page_editor_entity()
                        .map(|e| e.read(cx).local_commits())
                })
                .flatten();
            let last_seen_keyboard_h =
                (!presentation.captures_input()).then_some(shell.last_safe_area.keyboard);
            if presentation.captures_input() {
                shell.contrib_focus_sync = ContribFocusSync::Claim;
            }
            shell.contributions.active_sheet = Some(ActiveContributedSheet {
                id: sheet.id,
                instance_id,
                title: sheet.title,
                title_in: sheet.title_in,
                takes_text: sheet.takes_text,
                presentation,
                bound_local_commits,
                last_seen_keyboard_h,
                view,
                on_sub_overlay_cancel: None,
            });
            #[cfg(not(target_family = "wasm"))]
            shell.reconcile_contributed_media();
            let animate = presentation.animates_slide() && !reduce_motion;
            shell
                .state
                .open_contributed_sheet(presentation, bound_doc_id, animate, now_ms);
            cx.notify();
            true
        })
    }

    /// Close the currently open contributed overlay, returning `true` if one was open.
    pub fn close_bottom_sheet(&self, cx: &mut App) -> bool {
        let Some(entity) = self.ready() else {
            return false;
        };
        let reduce_motion = cx.reduce_motion();
        entity.update(cx, |shell, cx| {
            if shell.state.active_sheet != MobileSheet::Contributed {
                return false;
            }
            let now_ms = shell.now_ms(cx);
            shell.state.contrib_sub_overlay_active = false;
            let presentation = shell
                .contributions
                .active_sheet
                .as_mut()
                .map(|active| {
                    active.on_sub_overlay_cancel = None;
                    active.presentation
                })
                .unwrap_or(shell.state.contrib_sheet_presentation);
            let animate = presentation.animates_slide() && !reduce_motion;
            shell.state.close_contributed_sheet(animate, now_ms);
            #[cfg(not(target_family = "wasm"))]
            shell.reconcile_contributed_media();
            cx.notify();
            true
        })
    }

    /// Switch the presentation strategy of the active contributed overlay in place (for example,
    /// from [`ContributedPresentation::FullScreen`] to a non-capturing
    /// [`ContributedPresentation::BottomDock`]).
    ///
    /// When switching to a non-capturing dock, clears sub-overlay state. The editor that had
    /// focus gets it back with its selection. The keyboard stays down until the user resumes
    /// editing unless a rendered child of the overlay still has focus.
    /// Callers must apply any document edits before switching into `captures_input: false`, so
    /// the recorded `local_commits` baseline does not treat the caller's own edit as a user edit.
    pub fn set_presentation(&self, presentation: ContributedPresentation, cx: &mut App) -> bool {
        let Some(entity) = self.ready() else {
            return false;
        };
        let reduce_motion = cx.reduce_motion();
        entity.update(cx, |shell, cx| {
            if shell.state.active_sheet != MobileSheet::Contributed {
                return false;
            }
            let page_doc_id = shell.state.page_doc_id().map(str::to_owned);
            let page_commits = shell
                .page_editor_entity()
                .map(|e| e.read(cx).local_commits());
            let current_keyboard_h = shell.last_safe_area.keyboard;
            let Some(active) = shell.contributions.active_sheet.as_mut() else {
                return false;
            };
            let prev = active.presentation;
            active.presentation = presentation;
            shell.state.contrib_sheet_presentation = presentation;
            if !presentation.captures_input() {
                shell.state.contrib_sheet_bound_doc_id = page_doc_id;
                active.bound_local_commits = page_commits;
                active.last_seen_keyboard_h = Some(current_keyboard_h);
                shell.state.contrib_sub_overlay_active = false;
                active.on_sub_overlay_cancel = None;
            } else if !prev.captures_input() {
                active.bound_local_commits = None;
                active.last_seen_keyboard_h = None;
                shell.contrib_focus_sync = ContribFocusSync::Claim;
            }
            if !presentation.isolates_background() {
                shell.state.focused_a11y_id = None;
            }
            if !presentation.animates_slide() || reduce_motion {
                let now_ms = shell.now_ms(cx);
                shell
                    .state
                    .sheet_motion
                    .settle(now_ms + ui_kit::SWIPE_DIALOG_OPEN_MS + 1.0);
            }
            cx.notify();
            true
        })
    }

    /// Presentation strategy of the currently active contributed overlay, if any.
    pub fn active_presentation(&self, cx: &App) -> Option<ContributedPresentation> {
        let entity = self.shell.upgrade()?;
        let shell = entity.read(cx);
        (shell.state.active_sheet == MobileSheet::Contributed)
            .then(|| {
                shell
                    .contributions
                    .active_sheet
                    .as_ref()
                    .map(|s| s.presentation)
            })
            .flatten()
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

    /// The semantics of the sheet instance that got this handle in [`ContributedSheet::build`].
    pub fn semantics(&self) -> Option<SheetSemantics> {
        let instance_id = self.owner_instance?;
        let slot = self.semantics.as_ref()?.clone();
        slot.borrow_mut()
            .get_or_insert_with(|| super::SemanticsCollector::with_shell(self.shell.clone()));
        Some(SheetSemantics::new(instance_id, slot))
    }

    /// Request a native OS image or file pick on behalf of the active contributed sheet instance
    /// that received this handle in [`ContributedSheet::build`].
    ///
    /// Returns [`PickStartError::Unavailable`] when called on a non-view handle, while rendering,
    /// on Wasm, when native media picking is disabled, or after the sheet instance closes or
    /// reopens. Returns [`PickStartError::Busy`] when another picker request already occupies the
    /// single native media slot.
    pub fn request_media_pick(
        &self,
        kind: MediaPickKind,
        done: impl FnOnce(Option<PickedMediaInput>, &mut App) + 'static,
        cx: &mut App,
    ) -> Result<(), PickStartError> {
        #[cfg(target_family = "wasm")]
        {
            let _ = (kind, done, cx);
            Err(PickStartError::Unavailable)
        }
        #[cfg(not(target_family = "wasm"))]
        {
            let Some(instance_id) = self.owner_instance else {
                return Err(PickStartError::Unavailable);
            };
            let Some(entity) = self.ready() else {
                return Err(PickStartError::Unavailable);
            };
            entity.update(cx, |shell, cx| {
                shell.start_contributed_media_pick(instance_id, kind, Box::new(done), cx)
            })
        }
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
            self.state.contrib_sheet_presentation = ContributedPresentation::BottomSheet;
            self.state.contrib_sheet_bound_doc_id = None;
            #[cfg(not(target_family = "wasm"))]
            self.reconcile_contributed_media();
        } else if let Some(active) = self.contributions.active_sheet.as_ref() {
            self.state.contrib_sheet_title = Some(active.title(self.state.locale()));
            self.state.contrib_sheet_presentation = active.presentation;
        }
    }

    /// Keep focus aligned between contributed overlays and the embedded editor.
    pub(crate) fn sync_contributed_focus(
        &mut self,
        editor_entity: Option<&ui::Entity<playground::PlaygroundView>>,
        now_ms: f64,
        window: &mut ui::Window,
        cx: &mut Context<Self>,
    ) {
        let sync = std::mem::take(&mut self.contrib_focus_sync);
        // The overlay wrapper takes the focus from the shell fields and the editor, so a page
        // that stays in view under the overlay does not take it back. A field inside the overlay
        // requests the focus for itself.
        let mut overlay_captures_input = self.state.active_sheet == MobileSheet::Contributed
            && self.state.active_sheet_captures_input();
        if sync == ContribFocusSync::Claim && overlay_captures_input {
            let origin = editor_entity.and_then(|editor| {
                let view = editor.read(cx);
                view.editor_input_is_focused(window)
                    .then(|| (editor.entity_id(), view.page_generation()))
            });
            self.contrib_focus_origin.get_or_insert(origin);
            if (editor_entity.is_some() || self.contributed_sheet_takes_text())
                && !self.contrib_sheet_focus.contains_focused(window, cx)
            {
                window.focus(&self.contrib_sheet_focus, cx);
            }
        }
        // An unmasked capturing bottom dock leaves the page above it interactive. When focus moves
        // into the embedded editor, yield the dock so the editor keeps focus and input routing.
        let capturing_dock_yielded = sync != ContribFocusSync::Claim
            && overlay_captures_input
            && matches!(
                self.state.contrib_sheet_presentation,
                ContributedPresentation::BottomDock {
                    captures_input: true
                }
            )
            && editor_entity.is_some_and(|editor| editor.read(cx).editor_input_is_focused(window));
        if capturing_dock_yielded {
            self.state.close_contributed_sheet(false, now_ms);
            self.sync_contributed_sheet(cx);
            self.contrib_focus_origin = None;
            overlay_captures_input = false;
        }
        if !overlay_captures_input && let Some(origin) = self.contrib_focus_origin.take() {
            // A field can keep its focus handle after it stops rendering.
            let rendered_sheet_child_focused =
                self.contrib_sheet_focus.contains_focused(window, cx)
                    && !self.contrib_sheet_focus.is_focused(window);
            let keep_keyboard_down = self.state.active_sheet == MobileSheet::Contributed
                && !rendered_sheet_child_focused;
            match editor_entity.filter(|editor| {
                origin == Some((editor.entity_id(), editor.read(cx).page_generation()))
            }) {
                Some(editor) => editor.update(cx, |view, cx| {
                    view.focus_editor(window, cx);
                    cx.notify();
                    if keep_keyboard_down {
                        view.dismiss_software_keyboard(cx);
                    }
                }),
                None if !self.search_focus.is_focused(window) => window.blur(cx),
                None => {}
            }
        }
    }

    /// Whether a non-capturing bottom dock should yield because the keyboard rose on a rising
    /// edge (after entering passthrough mode) or the bound page editor received a local edit.
    pub(crate) fn passive_dock_should_yield(&mut self, keyboard: f32, cx: &App) -> bool {
        if self.state.active_sheet != MobileSheet::Contributed
            || self.state.contrib_sheet_presentation.captures_input()
        {
            return false;
        }
        let current_commits = self
            .page_editor_entity()
            .map(|editor| editor.read(cx).local_commits());
        let Some(sheet) = self.contributions.active_sheet.as_mut() else {
            return false;
        };
        if let (Some(bound), Some(current)) = (sheet.bound_local_commits, current_commits)
            && current != bound
        {
            return true;
        }
        match sheet.last_seen_keyboard_h.as_mut() {
            Some(last) if keyboard > *last + 0.5 => true,
            Some(last) => {
                *last = last.min(keyboard);
                false
            }
            None => {
                sheet.last_seen_keyboard_h = Some(keyboard);
                false
            }
        }
    }

    /// Title of the active or closing contributed bottom sheet.
    pub(crate) fn contributed_sheet_title(&self) -> &'static str {
        self.contributions
            .active_sheet
            .as_ref()
            .map_or("", |sheet| sheet.title(self.state.locale()))
    }

    /// Whether the active contributed overlay hosts text input and owns shell input focus.
    pub(crate) fn contributed_sheet_takes_text(&self) -> bool {
        self.state.active_sheet == MobileSheet::Contributed
            && self
                .contributions
                .active_sheet
                .as_ref()
                .is_some_and(|sheet| sheet.takes_text && sheet.presentation.captures_input())
    }

    /// View element of the active or closing contributed bottom sheet.
    pub(crate) fn contributed_sheet_view(&self) -> Option<AnyElement> {
        let sheet = self.contributions.active_sheet.as_ref()?;
        Some(super::semantics::wrap_contributed_sheet_view(
            sheet.view.clone(),
            sheet.instance_id,
            self.contributions.semantics.as_ref(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::Cell, rc::Rc};

    use affine_client::{DirectKind, Origin};
    use ui::{
        Context, Edges, IntoElement, Render, Styled, Window, WindowInsets, div, prelude::*, px,
    };
    use ui_tokens::icons;

    use super::*;
    use crate::{
        BackOutcome, KeyboardToolbarAction, MobileBackCoordinator, MobileRoute, MobileSheet,
        contributions::{ShellNavigation, WindowContributions, tests::MobileTestHost},
        state::DocMode,
    };

    struct StubOverlayView {
        id: &'static str,
        height: f32,
    }

    impl Render for StubOverlayView {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .id(self.id)
                .snapshot(
                    ui::snap_id!("{}", self.id),
                    Some(ui::snap_id!("mobile.shell.root")),
                )
                .w_full()
                .h(px(self.height))
        }
    }

    #[test]
    fn fullscreen_presentation_hides_chrome_isolates_background_and_preserves_page_editor() {
        let host = MobileTestHost::open(None, None);
        let sub_cancelled = Rc::new(Cell::new(false));
        let (sheets, doc_id) = host.update(|shell, _, cx| {
            let doc_id = shell.state.active_workspace().docs[0].id.clone();
            shell
                .state
                .open_doc(&doc_id, Origin::Direct(DirectKind::Home));
            let mut slots = WindowContributions { shell };
            slots.register_bottom_sheet(ContributedSheet {
                id: "contrib.full",
                title: "Full View",
                title_in: None,
                takes_text: true,
                presentation: ContributedPresentation::FullScreen,
                visible: None,
                build: Rc::new(|_, _, cx| {
                    cx.new(|_| StubOverlayView {
                        id: "contrib.full.body",
                        height: 200.0,
                    })
                    .into()
                }),
            });
            let sheets = slots.sheets();
            cx.notify();
            (sheets, doc_id)
        });
        host.pump();

        let editor_id_before = host.update(|shell, _, _| {
            shell
                .page_editor_entity()
                .expect("live page editor")
                .entity_id()
        });

        assert!(
            host.app
                .update(|cx| sheets.open_bottom_sheet("contrib.full", cx))
        );
        assert!(host.update(|shell, _, cx| {
            let now = shell.clock_ms(cx);
            shell.state.sheet_motion.snapshot_at(now).accepts_input
        }));
        host.pump();

        let snap = host.frame_snapshot();
        assert!(snap.elements.contains_key("mobile.sheet.fullscreen"));
        assert!(snap.elements.contains_key("contrib.full.body"));
        assert!(!snap.elements.contains_key("mobile.sheet.backdrop"));
        assert!(!snap.elements.contains_key("mobile.sheet.grabber"));
        assert!(!snap.elements.contains_key("mobile.sheet.done_btn"));
        assert!(!snap.elements.contains_key("mobile.sheet.scroll_viewport"));
        assert!(!snap.elements.contains_key("mobile.tab.home"));
        let full_bounds = snap.elements["mobile.sheet.fullscreen"].bounds;
        assert_eq!(full_bounds.width, 390.0);
        assert_eq!(full_bounds.height, 844.0);

        let (has_text, a11y, editor_id_during) = host.update(|shell, _, _| {
            (
                shell.contributed_sheet_takes_text(),
                shell.published_a11y_tree().clone(),
                shell
                    .page_editor_entity()
                    .expect("page editor stays alive")
                    .entity_id(),
            )
        });
        assert!(has_text);
        assert_eq!(editor_id_during, editor_id_before);
        assert!(crate::validate_accessibility_tree(&a11y).is_empty());
        assert!(!a11y.nodes.contains_key("app.main"));
        assert!(!a11y.nodes.contains_key("mobile.sheet.done_btn"));
        assert_eq!(a11y.nodes["app.sheet.dialog"].bounds.height, 844.0);

        // Back stack: cancel sub-overlay first, then close fullscreen back to the live Page route.
        let cancel_flag = sub_cancelled.clone();
        host.app.update(|cx| {
            sheets.set_sub_overlay(true, Some(Rc::new(move |_| cancel_flag.set(true))), cx);
        });
        let outcome1 = host.update(|shell, _, cx| {
            let now = shell.clock_ms(cx);
            let out = MobileBackCoordinator::handle_back(&mut shell.state, now);
            cx.notify();
            out
        });
        assert_eq!(outcome1, BackOutcome::CancelledConfirmation);
        host.pump();
        assert!(sub_cancelled.get());
        assert!(host.app.update(|cx| sheets.is_open("contrib.full", cx)));

        let outcome2 = host.update(|shell, _, cx| {
            let now = shell.clock_ms(cx);
            let out = MobileBackCoordinator::handle_back(&mut shell.state, now);
            cx.notify();
            out
        });
        assert_eq!(outcome2, BackOutcome::ClosedSheet(MobileSheet::Contributed));
        host.pump();
        assert!(!host.app.update(|cx| sheets.is_open("contrib.full", cx)));
        let (route_after, editor_id_after) = host.update(|shell, _, _| {
            (
                shell.state.route.clone(),
                shell
                    .page_editor_entity()
                    .expect("page editor preserved after close")
                    .entity_id(),
            )
        });
        assert_eq!(route_after, MobileRoute::Page(doc_id));
        assert_eq!(editor_id_after, editor_id_before);
    }

    #[test]
    fn bottom_dock_capturing_and_passthrough_modes_and_in_place_switch() {
        let base_insets = WindowInsets {
            safe_area: Edges {
                bottom: px(34.0),
                ..Edges::default()
            },
            ..WindowInsets::default()
        };
        let ime_insets = WindowInsets {
            ime: Edges {
                bottom: px(260.0),
                ..Edges::default()
            },
            ..base_insets
        };
        // Drive real window insets (no shell override) so the embedded editor observes the same
        // `window.insets()` that native iOS and Android hosts report.
        let host = MobileTestHost::open(None, None);
        host.headless.set_insets(base_insets.clone());
        let (sheets, doc_id, second_doc_id) = host.update(|shell, _, cx| {
            let doc_id = shell.state.active_workspace().docs[0].id.clone();
            let second_doc_id = shell.state.active_workspace().docs[1].id.clone();
            shell
                .state
                .open_doc(&doc_id, Origin::Direct(DirectKind::Home));
            let mut slots = WindowContributions { shell };
            slots.add_keyboard_toolbar_action(KeyboardToolbarAction {
                id: "contrib.dock_kb",
                label: "KB",
                label_in: None,
                icon: icons::INFORMATION,
                visible: None,
                run: Rc::new(|_, _| {}),
            });
            slots.register_bottom_sheet(ContributedSheet {
                id: "contrib.dock_capture",
                title: "Inline Dock",
                title_in: None,
                takes_text: true,
                presentation: ContributedPresentation::BottomDock {
                    captures_input: true,
                },
                visible: None,
                build: Rc::new(|_, _, cx| {
                    cx.new(|_| StubOverlayView {
                        id: "contrib.dock.body",
                        height: 120.0,
                    })
                    .into()
                }),
            });
            slots.register_bottom_sheet(ContributedSheet {
                id: "contrib.dock_passive",
                title: "Receipt Dock",
                title_in: None,
                takes_text: true,
                presentation: ContributedPresentation::BottomDock {
                    captures_input: false,
                },
                visible: None,
                build: Rc::new(|_, _, cx| {
                    cx.new(|_| StubOverlayView {
                        id: "contrib.receipt.body",
                        height: 52.0,
                    })
                    .into()
                }),
            });
            let sheets = slots.sheets();
            cx.notify();
            (sheets, doc_id, second_doc_id)
        });
        host.pump();

        // 1. Capturing BottomDock: unmasked, owns text input and back stack, releases hit on frame 0.
        assert!(
            host.app
                .update(|cx| sheets.open_bottom_sheet("contrib.dock_capture", cx))
        );
        host.pump();
        let capture_snap = host.frame_snapshot();
        assert!(capture_snap.elements.contains_key("mobile.sheet.dock"));
        assert!(capture_snap.elements.contains_key("contrib.dock.body"));
        assert!(!capture_snap.elements.contains_key("mobile.sheet.backdrop"));
        assert!(!capture_snap.elements.contains_key("mobile.sheet.grabber"));
        assert!(!capture_snap.elements.contains_key("mobile.sheet.done_btn"));
        assert!(!capture_snap.elements.contains_key("mobile.tab.home"));
        assert!(host.update(|shell, _, _| shell.contributed_sheet_takes_text()));
        #[cfg(not(target_family = "wasm"))]
        assert!(host.update(|shell, _, _| shell.has_text_field()));

        let (back_capture, frame0_accepts_input) = host.update(|shell, _, cx| {
            let now = shell.clock_ms(cx);
            let out = MobileBackCoordinator::handle_back(&mut shell.state, now);
            let accepts = shell.state.sheet_motion.snapshot_at(now).accepts_input;
            cx.notify();
            (out, accepts)
        });
        assert_eq!(
            back_capture,
            BackOutcome::ClosedSheet(MobileSheet::Contributed)
        );
        assert!(!frame0_accepts_input);
        host.pump();

        // 2. Switch in place from capturing BottomDock to non-capturing BottomDock (receipt mode):
        // releases focus, hides keyboard toolbar, has_text_field == false, does not intercept back.
        assert!(
            host.app
                .update(|cx| sheets.open_bottom_sheet("contrib.dock_capture", cx))
        );
        host.pump();
        assert!(host.app.update(|cx| {
            sheets.set_presentation(
                ContributedPresentation::BottomDock {
                    captures_input: false,
                },
                cx,
            )
        }));
        assert_eq!(
            host.app.update(|cx| sheets.active_presentation(cx)),
            Some(ContributedPresentation::BottomDock {
                captures_input: false,
            })
        );
        host.pump();
        let passive_snap = host.frame_snapshot();
        assert!(passive_snap.elements.contains_key("mobile.sheet.dock"));
        assert!(
            !passive_snap
                .elements
                .contains_key("mobile.keyboard_toolbar.contrib")
        );
        assert!(!passive_snap.elements.contains_key("mobile.sheet.backdrop"));
        assert!(!passive_snap.elements.contains_key("mobile.sheet.done_btn"));
        assert!(host.update(|shell, window, _| {
            !shell.contributed_sheet_takes_text()
                && !shell.search_focus.is_focused(window)
                && !shell.state.page_session.keyboard_toolbar_visible
        }));
        #[cfg(not(target_family = "wasm"))]
        assert!(host.update(|shell, _, _| !shell.has_text_field()));

        let passive_a11y = host.update(|shell, _, _| shell.published_a11y_tree().clone());
        assert!(crate::validate_accessibility_tree(&passive_a11y).is_empty());
        assert!(passive_a11y.nodes.contains_key("app.main"));
        assert!(passive_a11y.nodes.contains_key("app.sheet.dialog"));
        assert!(!passive_a11y.nodes.contains_key("mobile.sheet.done_btn"));

        // Back navigation passes through to Page history, auto-closes the bound non-capturing dock,
        // and leaves Home's 4-tab bar visible.
        let back_passive = host.update(|shell, _, cx| {
            let now = shell.clock_ms(cx);
            let out = MobileBackCoordinator::handle_back(&mut shell.state, now);
            cx.notify();
            out
        });
        assert_eq!(back_passive, BackOutcome::NavigatedBack);
        host.pump();
        assert_eq!(
            host.update(|shell, _, _| shell.state.route.clone()),
            MobileRoute::Home
        );
        assert!(
            !host
                .app
                .update(|cx| sheets.is_open("contrib.dock_capture", cx))
        );
        let home_snap = host.frame_snapshot();
        assert!(!home_snap.elements.contains_key("mobile.sheet.dock"));
        assert!(home_snap.elements.contains_key("mobile.tab.home"));
        assert!(home_snap.elements.contains_key("mobile.tab.explorer"));
        assert!(home_snap.elements.contains_key("mobile.tab.journals"));
        assert!(home_snap.elements.contains_key("mobile.tab.new_page"));

        // 3. Direct open of non-capturing BottomDock: auto-closes on switching to another doc,
        // and yields immediately when the software keyboard rises while passing real IME height
        // to the editor.
        host.update(|shell, _, cx| {
            shell
                .state
                .open_doc(&doc_id, Origin::Direct(DirectKind::Home));
            cx.notify();
        });
        host.pump();
        assert!(
            host.app
                .update(|cx| sheets.open_bottom_sheet("contrib.dock_passive", cx))
        );
        host.pump();
        assert!(host.update(|shell, _, _| !shell.contributed_sheet_takes_text()));
        #[cfg(not(target_family = "wasm"))]
        assert!(host.update(|shell, _, _| !shell.has_text_field()));

        // Navigating to another doc auto-closes the bound non-capturing dock.
        host.update(|shell, _, cx| {
            shell
                .state
                .open_doc(&second_doc_id, Origin::Direct(DirectKind::Home));
            cx.notify();
        });
        host.pump();
        assert!(
            !host
                .app
                .update(|cx| sheets.is_open("contrib.dock_passive", cx))
        );

        // Raising the keyboard while a non-capturing dock is open delivers real ime.bottom to the
        // editor and auto-closes the dock to yield.
        assert!(
            host.app
                .update(|cx| sheets.open_bottom_sheet("contrib.dock_passive", cx))
        );
        host.pump();
        assert!(
            host.app
                .update(|cx| sheets.is_open("contrib.dock_passive", cx))
        );
        host.update(|shell, window, cx| {
            if let Some(editor) = shell.page_editor_entity().cloned() {
                let block_id = editor
                    .read(cx)
                    .page_snapshot()
                    .and_then(|snap| {
                        snap.root
                            .as_ref()
                            .and_then(|r| r.children.first())
                            .and_then(|n| n.children.first())
                            .map(|b| b.id.clone())
                    })
                    .expect("first body block");
                editor.update(cx, |pv, cx| {
                    pv.dispatch_overlay(
                        playground::overlays::OverlayEvent::SetSelection(Some(
                            playground::overlays::ActiveSelection::caret(&block_id, 0),
                        )),
                        window,
                        cx,
                    );
                });
            }
            shell.set_insets_override(Some(ime_insets.clone()));
            cx.notify();
        });
        host.pump();
        assert!(
            !host
                .app
                .update(|cx| sheets.is_open("contrib.dock_passive", cx))
        );
        let ime_snap = host.frame_snapshot();
        assert!(!ime_snap.elements.contains_key("mobile.sheet.dock"));
        assert!(
            ime_snap
                .elements
                .contains_key("mobile.keyboard_toolbar.contrib")
        );
        assert!(host.update(|shell, _, _| shell.state.page_session.keyboard_toolbar_visible));

        // 4. Edge-triggered keyboard yield: switching into passthrough mode while the keyboard is
        // still open (ime = 260) keeps the dock alive as the keyboard lowers to 0, then closes on
        // the next rising edge (0 -> 260).
        assert!(
            host.app
                .update(|cx| sheets.open_bottom_sheet("contrib.dock_capture", cx))
        );
        host.pump();
        assert!(host.app.update(|cx| {
            sheets.set_presentation(
                ContributedPresentation::BottomDock {
                    captures_input: false,
                },
                cx,
            )
        }));
        host.pump();
        assert!(
            host.app
                .update(|cx| sheets.is_open("contrib.dock_capture", cx))
        );

        // Keyboard lowers to 0: dock stays open.
        host.update(|shell, _, cx| {
            shell.set_insets_override(Some(base_insets));
            cx.notify();
        });
        host.pump();
        assert!(
            host.app
                .update(|cx| sheets.is_open("contrib.dock_capture", cx))
        );

        // Keyboard rises again (0 -> 260): rising edge closes the dock.
        host.update(|shell, _, cx| {
            shell.set_insets_override(Some(ime_insets));
            cx.notify();
        });
        host.pump();
        assert!(
            !host
                .app
                .update(|cx| sheets.is_open("contrib.dock_capture", cx))
        );
    }

    #[test]
    fn bottom_dock_flex_layout_overlap_ime_tabbar_and_restore() {
        use blocksuite_playground_doc::schema::{BlockSpec, ParagraphType};
        use playground::overlays::{ActiveSelection, OverlayEvent};

        let base_insets = WindowInsets {
            safe_area: Edges {
                bottom: px(34.0),
                ..Edges::default()
            },
            ..WindowInsets::default()
        };
        let ime_insets = WindowInsets {
            ime: Edges {
                bottom: px(260.0),
                ..Edges::default()
            },
            ..base_insets
        };
        // Drive real window insets (no shell override) so the embedded editor observes the same
        // `window.insets()` that native iOS and Android hosts report.
        let host = MobileTestHost::open(None, None);
        host.headless.set_insets(base_insets.clone());
        let (sheets, editors, doc_id, doc_scope) = host.update(|shell, _, cx| {
            let doc_id = shell.state.active_workspace().docs[0].id.clone();
            let doc_scope = shell.doc_scope(&doc_id);
            shell
                .state
                .open_doc(&doc_id, Origin::Direct(DirectKind::Home));
            let mut slots = WindowContributions { shell };
            slots.register_bottom_sheet(ContributedSheet {
                id: "contrib.dock_layout_passive",
                title: "Passive Dock",
                title_in: None,
                takes_text: false,
                presentation: ContributedPresentation::BottomDock {
                    captures_input: false,
                },
                visible: None,
                build: Rc::new(|_, _, cx| {
                    cx.new(|_| StubOverlayView {
                        id: "contrib.dock_layout_passive.body",
                        height: 120.0,
                    })
                    .into()
                }),
            });
            slots.register_bottom_sheet(ContributedSheet {
                id: "contrib.dock_layout_capture",
                title: "Capture Dock",
                title_in: None,
                takes_text: true,
                presentation: ContributedPresentation::BottomDock {
                    captures_input: true,
                },
                visible: None,
                build: Rc::new(|_, _, cx| {
                    cx.new(|_| StubOverlayView {
                        id: "contrib.dock_layout_capture.body",
                        height: 140.0,
                    })
                    .into()
                }),
            });
            let sheets = slots.sheets();
            let editors = slots.editors();
            cx.notify();
            (sheets, editors, doc_id, doc_scope)
        });
        host.pump();

        // Populate enough trailing paragraphs so the final block lies well past one screen.
        let handle = host
            .app
            .update(|cx| editors.for_doc(&doc_scope, cx))
            .expect("live page editor handle");
        let note_id = host
            .app
            .update(|cx| handle.read_page(cx))
            .expect("read page")
            .root
            .as_ref()
            .and_then(|root| root.children.first())
            .map(|note| note.id.clone())
            .expect("first note");
        let last_block_id = "dock-layout-tail-27".to_owned();
        let last_block_text = "Final paragraph near document end for bottom dock layout test";
        let note_for_edit = note_id.clone();
        host.app
            .update(|cx| {
                handle.edit_page(cx, move |page| {
                    for idx in 0..28 {
                        let id = format!("dock-layout-tail-{idx}");
                        let text = if idx == 27 {
                            last_block_text.to_owned()
                        } else {
                            format!("Filler paragraph {idx} extending document past viewport")
                        };
                        page.add_block(
                            &id,
                            BlockSpec::Paragraph {
                                paragraph_type: ParagraphType::Text,
                                text,
                            },
                            Some(&note_for_edit),
                            None,
                            100 + idx as u64,
                        )?;
                    }
                    Ok(())
                })
            })
            .expect("append trailing paragraphs");
        host.pump();

        let select_tail = |host: &MobileTestHost| {
            let tail_id = last_block_id.clone();
            let tail_len = last_block_text.encode_utf16().count();
            host.update(|shell, window, cx| {
                let editor = shell
                    .page_editor_entity()
                    .expect("live page editor")
                    .clone();
                editor.update(cx, |pv, cx| {
                    pv.dispatch_overlay(
                        OverlayEvent::SetSelection(Some(ActiveSelection {
                            block_id: tail_id,
                            start_utf16: 0,
                            end_utf16: tail_len,
                        })),
                        window,
                        cx,
                    );
                });
                cx.notify();
            });
            host.pump();
        };

        // 1. No dock: record baseline reading-mode page surface geometry (with tabbar + bottom
        // safe area), then select the end-of-document block to verify baseline selection visibility.
        let baseline_snap = host.frame_snapshot();
        assert!(!baseline_snap.elements.contains_key("mobile.sheet.dock"));
        assert!(baseline_snap.elements.contains_key("mobile.tabbar"));
        let baseline_surface = baseline_snap.elements["page.editor_surface"].bounds;
        let baseline_bottom = baseline_surface.y + baseline_surface.height;
        select_tail(&host);
        let baseline_sel_snap = host.frame_snapshot();
        assert!(baseline_sel_snap.elements.contains_key("page.selection"));

        // 2a. Non-capturing BottomDock open: page surface sits strictly above the dock (0pt overlap),
        // end-of-document block & selection stay unoccluded, and page above remains scrollable.
        assert!(
            host.app
                .update(|cx| sheets.open_bottom_sheet("contrib.dock_layout_passive", cx))
        );
        host.pump();
        select_tail(&host);
        let passive_snap = host.frame_snapshot();
        let passive_dock = passive_snap.elements["mobile.sheet.dock"].bounds;
        let passive_surface = passive_snap.elements["page.editor_surface"].bounds;
        let passive_surface_bottom = passive_surface.y + passive_surface.height;
        assert!(
            passive_surface_bottom <= passive_dock.y + 0.5,
            "page surface bottom ({passive_surface_bottom}) must not overlap bottom dock top ({})",
            passive_dock.y
        );
        assert!(
            passive_surface.height < baseline_surface.height - 50.0,
            "page surface height ({}) should shrink below baseline ({}) while dock is open",
            passive_surface.height,
            baseline_surface.height
        );

        let selection_bounds = passive_snap.elements["page.selection"].bounds;
        assert!(
            selection_bounds.y + selection_bounds.height <= passive_dock.y + 0.5,
            "end-of-doc selection bottom ({}) must not overlap bottom dock top ({})",
            selection_bounds.y + selection_bounds.height,
            passive_dock.y
        );
        let tail_key = format!("page.block.{last_block_id}");
        let tail_bounds = passive_snap.elements[&tail_key].bounds;
        assert!(
            tail_bounds.y + tail_bounds.height <= passive_dock.y + 0.5,
            "end-of-doc block bottom ({}) must not overlap bottom dock top ({})",
            tail_bounds.y + tail_bounds.height,
            passive_dock.y
        );

        let scroll_before = host.update(|shell, _, cx| {
            shell
                .page_editor_entity()
                .expect("live page editor")
                .read(cx)
                .scroll_offset()
        });
        assert!(
            scroll_before > 100.0,
            "expected editor scrolled near document end, got {scroll_before}"
        );
        host.headless
            .dispatch_input(ui::PlatformInput::Scroll(ui::ScrollEvent {
                position: ui::point(
                    px(passive_surface.x + passive_surface.width * 0.5),
                    px(passive_surface.y + passive_surface.height * 0.5),
                ),
                delta: ui::ScrollDelta::Pixels(ui::point(px(0.0), px(120.0))),
                ..ui::ScrollEvent::default()
            }));
        host.pump();
        let scroll_after = host.update(|shell, _, cx| {
            shell
                .page_editor_entity()
                .expect("live page editor")
                .read(cx)
                .scroll_offset()
        });
        assert!(
            scroll_after < scroll_before,
            "page above non-capturing bottom dock must remain scrollable ({scroll_before} -> {scroll_after})"
        );

        // 2b. Capturing BottomDock open (with and without IME): page stays above dock, dock lifts
        // cleanly above IME, and the editor does not subtract IME height a second time.
        assert!(
            host.app
                .update(|cx| sheets.open_bottom_sheet("contrib.dock_layout_capture", cx))
        );
        host.pump();
        let capture_snap = host.frame_snapshot();
        let capture_dock = capture_snap.elements["mobile.sheet.dock"].bounds;
        let capture_surface = capture_snap.elements["page.editor_surface"].bounds;
        assert!(
            capture_surface.y + capture_surface.height <= capture_dock.y + 0.5,
            "page surface bottom ({}) must not overlap capturing dock top ({})",
            capture_surface.y + capture_surface.height,
            capture_dock.y
        );

        host.headless.set_insets(ime_insets.clone());
        host.update(|_, _, cx| cx.notify());
        host.pump();
        {
            let tail_id = last_block_id.clone();
            let tail_len = last_block_text.encode_utf16().count();
            host.update(|shell, window, cx| {
                let editor = shell
                    .page_editor_entity()
                    .expect("live page editor")
                    .clone();
                editor.update(cx, |pv, cx| {
                    pv.dispatch_overlay(
                        OverlayEvent::SetSelection(Some(ActiveSelection {
                            block_id: tail_id,
                            start_utf16: 0,
                            end_utf16: tail_len,
                        })),
                        window,
                        cx,
                    );
                });
                // Keep focus on the capturing dock while verifying IME layout geometry.
                window.focus(&shell.contrib_sheet_focus, cx);
                cx.notify();
            });
            host.pump();
        }
        let ime_dock_snap = host.frame_snapshot();
        let ime_dock = ime_dock_snap.elements["mobile.sheet.dock"].bounds;
        let ime_surface = ime_dock_snap.elements["page.editor_surface"].bounds;
        assert!(
            ime_dock.y + ime_dock.height <= 844.0 - 260.0 + 0.5,
            "capturing dock bottom ({}) must clear IME inset (584.0)",
            ime_dock.y + ime_dock.height
        );
        assert!(
            ime_surface.y + ime_surface.height <= ime_dock.y + 0.5,
            "page surface bottom ({}) must not overlap IME-lifted dock top ({})",
            ime_surface.y + ime_surface.height,
            ime_dock.y
        );
        // With real window insets (ime.bottom = 260, safe_area.bottom = 34), the embedded canvas
        // sits strictly above the dock + IME, so effective overlap is 0 and the end-of-doc
        // selection stays just above the dock instead of being pushed up by another 260 pt.
        let ime_selection = ime_dock_snap.elements["page.selection"].bounds;
        assert!(
            ime_selection.y + ime_selection.height <= ime_dock.y + 0.5,
            "IME-lifted dock must not overlap selection ({} vs {})",
            ime_selection.y + ime_selection.height,
            ime_dock.y
        );
        assert!(
            ime_dock.y - (ime_selection.y + ime_selection.height) < 120.0,
            "editor must not subtract window IME inset twice (selection bottom {} vs dock top {})",
            ime_selection.y + ime_selection.height,
            ime_dock.y
        );

        // The page goes back to reading mode, so the closed dock restores the baseline geometry.
        host.update(|shell, window, cx| {
            let editor = shell
                .page_editor_entity()
                .expect("live page editor")
                .clone();
            editor.update(cx, |pv, cx| {
                pv.dispatch_overlay(OverlayEvent::SetSelection(None), window, cx);
            });
            window.focus(&shell.contrib_sheet_focus, cx);
        });
        host.headless.set_insets(base_insets.clone());
        host.update(|_, _, cx| cx.notify());
        host.pump();

        // 2c. During close animation on Page route, tabbar stays hidden in both UI and a11y until
        // the dock finishes closing so it never jumps between body and dock mid-flight.
        assert!(host.app.update(|cx| sheets.close_bottom_sheet(cx)));
        host.platform
            .advance_clock(std::time::Duration::from_millis(40));
        host.pump();
        let mid_close_snap = host.frame_snapshot();
        assert!(mid_close_snap.elements.contains_key("mobile.sheet.dock"));
        assert!(
            !mid_close_snap.elements.contains_key("mobile.tabbar"),
            "tabbar must stay hidden during Page BottomDock close animation"
        );
        let mid_close_a11y = host.update(|shell, _, _| shell.published_a11y_tree().clone());
        assert!(
            !mid_close_a11y.nodes.contains_key("app.nav.tabbar"),
            "a11y tree must not publish tabbar during Page BottomDock close animation"
        );

        // 3. Dock closed: page surface height and bottom edge restore to baseline.
        host.platform
            .advance_clock(std::time::Duration::from_millis(600));
        host.pump();
        let restored_snap = host.frame_snapshot();
        assert!(!restored_snap.elements.contains_key("mobile.sheet.dock"));
        let restored_surface = restored_snap.elements["page.editor_surface"].bounds;
        let restored_bottom = restored_surface.y + restored_surface.height;
        assert!(
            (restored_surface.height - baseline_surface.height).abs() <= 0.5,
            "restored page surface height ({}) must match baseline ({})",
            restored_surface.height,
            baseline_surface.height
        );
        assert!(
            (restored_bottom - baseline_bottom).abs() <= 0.5,
            "restored page surface bottom ({restored_bottom}) must match baseline ({baseline_bottom})"
        );

        // 4. Non-Page route with non-capturing BottomDock: dock sits above tabbar, never below.
        host.update(|shell, _, cx| {
            let now = shell.clock_ms(cx);
            MobileBackCoordinator::handle_back(&mut shell.state, now);
            cx.notify();
        });
        host.pump();
        assert!(
            host.app
                .update(|cx| sheets.open_bottom_sheet("contrib.dock_layout_passive", cx))
        );
        host.pump();
        let home_dock_snap = host.frame_snapshot();
        let home_dock = home_dock_snap.elements["mobile.sheet.dock"].bounds;
        let home_tabbar = home_dock_snap.elements["mobile.tabbar"].bounds;
        assert!(
            home_dock.y + home_dock.height <= home_tabbar.y + 0.5,
            "on non-Page routes BottomDock bottom ({}) must sit above tabbar top ({})",
            home_dock.y + home_dock.height,
            home_tabbar.y
        );
        assert!(host.app.update(|cx| sheets.close_bottom_sheet(cx)));
        host.pump();

        // 5. Regression guard: with dock closed, root preserves `avoid_ime: true` so both Search
        // (`mobile.search.results`) and Edgeless (`edgeless.viewport`) shrink above the keyboard.
        host.headless.set_insets(ime_insets);
        host.update(|shell, _, cx| {
            shell.state.open_home_search();
            cx.notify();
        });
        host.pump();
        let search_ime_snap = host.frame_snapshot();
        assert!(!search_ime_snap.elements.contains_key("mobile.sheet.dock"));
        let search_results = search_ime_snap.elements["mobile.search.results"].bounds;
        assert!(
            search_results.y + search_results.height <= 844.0 - 260.0 + 0.5,
            "Search results bottom ({}) must clear IME (584.0) when dock is closed",
            search_results.y + search_results.height
        );
        // Also verify Edgeless route keeps root IME avoidance when dock is closed.
        host.update(|shell, _, cx| {
            let now = shell.clock_ms(cx);
            shell
                .state
                .open_doc(&doc_id, Origin::Direct(DirectKind::Home));
            shell
                .state
                .set_page_view_mode(&doc_id, crate::state::DocMode::Edgeless, now);
            cx.notify();
        });
        host.pump();
        let edgeless_ime_snap = host.frame_snapshot();
        let edgeless_vp = edgeless_ime_snap.elements["edgeless.viewport"].bounds;
        assert!(
            edgeless_vp.y + edgeless_vp.height <= 844.0 - 260.0 + 0.5,
            "Edgeless viewport bottom ({}) must clear IME (584.0) when dock is closed",
            edgeless_vp.y + edgeless_vp.height
        );
    }

    const FOCUS_OVERLAYS: [&str; 3] = [
        "contrib.focus.sheet",
        "contrib.focus.full",
        "contrib.focus.dock",
    ];
    const PASSIVE_DOCK: &str = "contrib.focus.passive";
    const OPEN_FOCUS_OVERLAY: &str = "contrib.focus.open";

    /// Opens the first document of the active workspace and registers the three overlays that
    /// capture input and one non-capturing dock.
    fn open_page_with_focus_overlays() -> (MobileTestHost, SheetHandle, ShellNavigation, String) {
        let host = MobileTestHost::open(None, None);
        let (sheets, nav, other_doc) = host.update(|shell, _, cx| {
            let docs = &shell.state.active_workspace().docs;
            let (doc_id, other_doc) = (docs[0].id.clone(), docs[1].id.clone());
            shell
                .state
                .open_doc(&doc_id, Origin::Direct(DirectKind::Home));
            let mut slots = WindowContributions { shell };
            for (id, presentation) in [
                (FOCUS_OVERLAYS[0], ContributedPresentation::BottomSheet),
                (FOCUS_OVERLAYS[1], ContributedPresentation::FullScreen),
                (
                    FOCUS_OVERLAYS[2],
                    ContributedPresentation::BottomDock {
                        captures_input: true,
                    },
                ),
                (
                    PASSIVE_DOCK,
                    ContributedPresentation::BottomDock {
                        captures_input: false,
                    },
                ),
            ] {
                slots.register_bottom_sheet(ContributedSheet {
                    id,
                    title: "Composer",
                    title_in: None,
                    takes_text: true,
                    presentation,
                    visible: None,
                    build: Rc::new(|_, _, cx| {
                        cx.new(|_| StubOverlayView {
                            id: "contrib.focus.body",
                            height: 120.0,
                        })
                        .into()
                    }),
                });
            }
            let sheets = slots.sheets();
            let toolbar_sheets = sheets.clone();
            slots.add_keyboard_toolbar_action(KeyboardToolbarAction {
                id: OPEN_FOCUS_OVERLAY,
                label: "Open sheet",
                label_in: None,
                icon: icons::INFORMATION,
                visible: None,
                run: Rc::new(move |_, cx| {
                    assert!(toolbar_sheets.open_bottom_sheet(FOCUS_OVERLAYS[1], cx));
                }),
            });
            let handles = (sheets, slots.navigation(), other_doc);
            cx.notify();
            handles
        });
        host.pump();
        (host, sheets, nav, other_doc)
    }

    /// Whether the page editor holds the focus, and its selection.
    fn editor_focus_state(host: &MobileTestHost) -> (bool, Option<playground::EditorSelection>) {
        host.update(|shell, window, cx| {
            let editor = shell.page_editor_entity().expect("page editor").read(cx);
            (
                editor.editor_input_is_focused(window),
                editor.editor_selection(cx),
            )
        })
    }

    #[test]
    fn input_overlays_take_and_return_editor_focus_and_builtin_text_sheets_focus_their_field() {
        let (host, sheets, _, _) = open_page_with_focus_overlays();
        let doc_id = host.update(|shell, _, _| shell.state.page_doc_id().expect("page").to_owned());

        // An overlay that captures input holds the focus on its wrapper, so no shell field and
        // no page under it takes text, and the host keeps the keyboard down until a field inside
        // the overlay takes the focus. When the overlay closes, the editor that had the focus gets
        // it back with its selection; on Home, where no editor shows, no element keeps the focus.
        let open_type_close = |id: &str| -> bool {
            assert!(host.app.update(|cx| sheets.open_bottom_sheet(id, cx)));
            host.pump();
            let blocked = host.update(|shell, window, cx| {
                shell.contrib_sheet_focus.is_focused(window)
                    && !shell.sheet_text_field_focused(window, cx)
            });
            host.update(|shell, window, cx| {
                let overlay = shell.contrib_sheet_focus.clone();
                window.focus(&overlay, cx);
            });
            assert!(host.app.update(|cx| sheets.close_bottom_sheet(cx)));
            host.pump();
            blocked
        };
        type FocusSetup = fn(
            &mut playground::PlaygroundView,
            &mut Window,
            &mut Context<playground::PlaygroundView>,
        );
        let caret_in_paragraph: FocusSetup =
            |view, window, cx| view.focus_first_text_block(window, cx);
        let caret_in_title: FocusSetup = |view, window, cx| {
            let root = view
                .shared_page_snapshot()
                .and_then(|snap| snap.root.as_ref().map(|root| root.id.clone()))
                .expect("page root");
            let caret = playground::editor_session::DocumentSelection::caret(
                playground::editor_session::DocPoint::new(root, 0),
            );
            view.select_document_range(caret, window, cx);
        };
        let edgeless_active_note: FocusSetup = |view, window, cx| {
            let note = view
                .shared_page_snapshot()
                .and_then(|snap| {
                    let root = snap.root.as_ref()?;
                    root.children.first().map(|note| note.id.clone())
                })
                .expect("note");
            assert!(view.edgeless_begin_inline_edit(&note, window, cx));
        };
        for (label, mode, setup) in [
            ("paragraph", DocMode::Page, caret_in_paragraph),
            ("title", DocMode::Page, caret_in_title),
            (
                "Edgeless Active Note",
                DocMode::Edgeless,
                edgeless_active_note,
            ),
        ] {
            host.update(|shell, _, cx| {
                shell.state.settings.enable_mobile_edgeless_editing = true;
                shell.state.set_page_view_mode(&doc_id, mode, 0.0);
                cx.notify();
            });
            host.pump();
            for id in FOCUS_OVERLAYS {
                host.update(|shell, window, cx| {
                    let editor = shell.page_editor_entity().expect("page editor").clone();
                    editor.update(cx, |view, cx| setup(view, window, cx));
                });
                host.pump();
                let before = editor_focus_state(&host);
                assert!(
                    before.0 && before.1.as_ref().is_some_and(|s| s.focus.is_some()),
                    "{label} {id}: focus and caret before open: {before:?}"
                );
                assert_eq!(
                    before.1.as_ref().map(|s| s.edgeless),
                    Some(mode == DocMode::Edgeless),
                    "{label} {id}"
                );
                assert!(
                    open_type_close(id),
                    "{label} {id}: no shell field takes text on open"
                );
                assert_eq!(
                    editor_focus_state(&host),
                    before,
                    "{label} {id}: editor focus and selection after close"
                );
            }
        }
        host.update(|shell, _, cx| {
            shell.state.set_page_view_mode(&doc_id, DocMode::Page, 0.0);
            cx.notify();
        });
        host.pump();
        let back = host.update(|shell, _, cx| {
            let now = shell.clock_ms(cx);
            let out = MobileBackCoordinator::handle_back(&mut shell.state, now);
            cx.notify();
            out
        });
        assert_eq!(back, BackOutcome::NavigatedBack);
        host.pump();
        assert_eq!(
            host.update(|shell, _, _| shell.state.route.clone()),
            MobileRoute::Home
        );
        for id in FOCUS_OVERLAYS {
            assert!(
                open_type_close(id),
                "{id} on Home: no shell field takes text on open"
            );
            assert!(
                host.update(|_, window, cx| window.focused(cx).is_none()),
                "{id} on Home: no focus after close"
            );
        }

        // A built-in sheet with a text field focuses that field when it opens.
        for sheet in [
            MobileSheet::SignIn,
            MobileSheet::AddServer,
            MobileSheet::Members,
        ] {
            host.update(|shell, _, cx| {
                let now = shell.clock_ms(cx);
                shell.state.open_sheet(sheet, now);
                cx.notify();
            });
            host.pump();
            assert!(
                host.update(|shell, window, _| shell.search_focus.is_focused(window)),
                "{sheet:?}"
            );
            host.update(|shell, _, cx| {
                let now = shell.clock_ms(cx);
                shell.state.close_sheet(now);
                cx.notify();
            });
            host.pump();
        }
    }

    #[test]
    fn overlay_focus_returns_at_the_end_of_an_update_only_to_the_page_that_had_it() {
        let (host, sheets, nav, other_doc) = open_page_with_focus_overlays();
        let focus_paragraph = || {
            host.update(|shell, window, cx| {
                let editor = shell.page_editor_entity().expect("page editor").clone();
                editor.update(cx, |view, cx| view.focus_first_text_block(window, cx));
            });
            host.pump();
            let before = editor_focus_state(&host);
            assert!(before.0 && before.1.as_ref().is_some_and(|s| s.focus.is_some()));
            before
        };

        // In one update, the overlay that captures input closes and a non-capturing dock opens,
        // or the overlay stops capturing input. The next frame gives the editor its focus and
        // selection back while the dock shows.
        type Swap = fn(&SheetHandle, &mut ui::App);
        let close_and_open_dock: Swap = |sheets, cx| {
            assert!(sheets.close_bottom_sheet(cx));
            assert!(sheets.open_bottom_sheet(PASSIVE_DOCK, cx));
        };
        let stop_capturing: Swap = |sheets, cx| {
            assert!(sheets.set_presentation(
                ContributedPresentation::BottomDock {
                    captures_input: false,
                },
                cx,
            ));
        };
        for (label, swap) in [
            ("close and open a dock", close_and_open_dock),
            ("stop capturing", stop_capturing),
        ] {
            for id in FOCUS_OVERLAYS {
                let before = focus_paragraph();
                assert!(host.app.update(|cx| sheets.open_bottom_sheet(id, cx)));
                host.pump();
                assert!(
                    !editor_focus_state(&host).0,
                    "{label} {id}: overlay holds the focus"
                );
                host.app.update(|cx| swap(&sheets, cx));
                host.pump();
                assert_eq!(
                    host.update(|shell, _, _| shell.state.active_sheet_captures_input()),
                    false,
                    "{label} {id}: a non-capturing dock shows"
                );
                assert_eq!(editor_focus_state(&host), before, "{label} {id}");
                assert!(host.app.update(|cx| sheets.close_bottom_sheet(cx)));
                host.pump();
            }
        }

        // A link from the overlay opens another document in the same editor. The editor of the
        // new page gets no caret, so the keyboard stays down.
        focus_paragraph();
        let generation = host.update(|shell, _, cx| {
            shell
                .page_editor_entity()
                .expect("page editor")
                .read(cx)
                .page_generation()
        });
        assert!(
            host.app
                .update(|cx| sheets.open_bottom_sheet(FOCUS_OVERLAYS[1], cx))
        );
        host.pump();
        assert!(host.app.update(|cx| nav.open_doc(&other_doc, cx)));
        host.pump();
        let (page, new_generation, selection, keyboard) = host.update(|shell, _, cx| {
            let editor = shell.page_editor_entity().expect("page editor").read(cx);
            (
                shell.state.page_doc_id().map(str::to_owned),
                editor.page_generation(),
                editor.editor_selection(cx).and_then(|s| s.focus),
                editor.wants_software_keyboard(),
            )
        });
        assert_eq!(page.as_deref(), Some(other_doc.as_str()));
        assert_ne!(new_generation, generation);
        assert_eq!(selection, None);
        assert!(!keyboard);
    }

    #[test]
    fn keyboard_toolbar_sheet_keeps_keyboard_down_in_passive_dock_until_editor_refocus() {
        for (initial_keyboard, keyboard_at_switch, falling_insets) in [
            (260.0, 260.0, &[120.0, 0.0][..]),
            (260.0, 120.0, &[0.0][..]),
            (260.0, 0.0, &[][..]),
            (0.0, 0.0, &[][..]),
        ] {
            let (host, sheets, _, _) = open_page_with_focus_overlays();
            let set_keyboard = |bottom| {
                host.headless.set_insets(WindowInsets {
                    ime: Edges {
                        bottom: px(bottom),
                        ..Edges::default()
                    },
                    ..WindowInsets::default()
                });
                host.update(|_, _, cx| cx.notify());
                host.pump();
                assert_eq!(
                    host.update(|shell, _, _| shell.last_safe_area.keyboard),
                    bottom
                );
            };
            let focus_editor = || {
                host.update(|shell, window, cx| {
                    let editor = shell.page_editor_entity().expect("page editor").clone();
                    editor.update(cx, |view, cx| view.focus_first_text_block(window, cx));
                    cx.notify();
                });
                host.pump();
            };
            let wants_keyboard = || {
                host.update(|shell, _, cx| {
                    shell
                        .page_editor_entity()
                        .expect("page editor")
                        .read(cx)
                        .wants_software_keyboard()
                })
            };

            set_keyboard(initial_keyboard);
            focus_editor();
            let before = editor_focus_state(&host);
            assert!(before.0 && wants_keyboard());
            assert!(
                host.frame_snapshot()
                    .elements
                    .contains_key(OPEN_FOCUS_OVERLAY)
            );
            host.update(|shell, _, cx| {
                assert!(shell.perform_a11y_action(
                    OPEN_FOCUS_OVERLAY,
                    crate::MobileA11yAction::Activate,
                    cx,
                ));
            });
            host.pump();
            set_keyboard(keyboard_at_switch);
            assert!(host.update(|shell, window, _| shell.contrib_sheet_focus.is_focused(window)));

            let dock = ContributedPresentation::BottomDock {
                captures_input: false,
            };
            assert!(host.app.update(|cx| sheets.set_presentation(dock, cx)));
            host.pump();

            let check_dock = |keyboard| {
                assert!(
                    host.frame_snapshot()
                        .elements
                        .contains_key("mobile.sheet.dock")
                );
                assert_eq!(editor_focus_state(&host), before);
                assert!(
                    !wants_keyboard(),
                    "the dock must keep the keyboard down at inset {keyboard} after a switch at {keyboard_at_switch}"
                );
            };
            check_dock(keyboard_at_switch);
            for &keyboard in falling_insets {
                set_keyboard(keyboard);
                check_dock(keyboard);
            }

            focus_editor();
            assert!(wants_keyboard());
            set_keyboard(260.0);
            let resumed = host.frame_snapshot();
            assert!(!resumed.elements.contains_key("mobile.sheet.dock"));
            assert!(resumed.elements.contains_key(OPEN_FOCUS_OVERLAY));
            assert!(editor_focus_state(&host).0);
        }
    }

    #[test]
    fn closed_overlay_gives_the_same_keyboard_state_with_and_without_text_input() {
        // (state before, keyboard height, `Dismiss` pressed, (toolbar, keyboard) after)
        let states = [
            ("software keyboard shown", 260.0, false, (false, false)),
            ("software keyboard dismissed", 260.0, true, (true, false)),
            ("hardware keyboard", 0.0, false, (true, true)),
        ];
        // Keyboard heights while the overlay shows.
        let inputs: [(&str, &[f32]); 4] = [
            ("no input", &[0.0]),
            ("closed with the keyboard up", &[0.0, 300.0]),
            ("keyboard down before the close", &[0.0, 300.0, 0.0]),
            ("keyboard taken over from the page", &[300.0]),
        ];
        // The passive dock yields to a rising keyboard, so it has no input case.
        let cases = FOCUS_OVERLAYS
            .into_iter()
            .flat_map(|id| inputs.map(|input| (id, input)))
            .chain([(PASSIVE_DOCK, inputs[0])]);
        for (id, (input, heights)) in cases {
            for (state, keyboard, dismiss, after) in states {
                let label = format!("{state}, {id}, {input}");
                let (host, sheets, _, _) = open_page_with_focus_overlays();
                let set_keyboard = |bottom| {
                    host.headless.set_insets(WindowInsets {
                        ime: Edges {
                            bottom: px(bottom),
                            ..Edges::default()
                        },
                        ..WindowInsets::default()
                    });
                    host.update(|_, _, cx| cx.notify());
                    host.pump();
                };
                let update_editor = |f: fn(
                    &mut playground::PlaygroundView,
                    &mut Window,
                    &mut Context<playground::PlaygroundView>,
                )| {
                    host.update(|shell, window, cx| {
                        let editor = shell.page_editor_entity().expect("page editor").clone();
                        editor.update(cx, |view, cx| f(view, window, cx));
                    });
                    host.pump();
                };
                let keyboard_state = || {
                    host.update(|shell, _, cx| {
                        let editor = shell.page_editor_entity().expect("page editor").read(cx);
                        (
                            editor.keyboard_toolbar_visible(),
                            editor.wants_software_keyboard(),
                        )
                    })
                };

                update_editor(|view, window, cx| view.focus_first_text_block(window, cx));
                set_keyboard(keyboard);
                if dismiss {
                    update_editor(|view, window, cx| {
                        view.dispatch_overlay(
                            playground::overlays::OverlayEvent::KeyboardToolbar(
                                playground::overlays::KeyboardToolbarAction::Dismiss,
                            ),
                            window,
                            cx,
                        );
                    });
                    set_keyboard(0.0);
                }
                let before = editor_focus_state(&host);
                assert!(before.0, "{label}: the editor has the focus");
                assert_eq!(keyboard_state(), (true, !dismiss), "{label}: before");

                assert!(host.app.update(|cx| sheets.open_bottom_sheet(id, cx)));
                host.pump();
                for &height in heights {
                    set_keyboard(height);
                    assert_eq!(
                        editor_focus_state(&host).0,
                        id == PASSIVE_DOCK,
                        "{label}: open"
                    );
                }
                assert!(host.app.update(|cx| sheets.close_bottom_sheet(cx)));
                host.pump();
                assert_eq!(editor_focus_state(&host), before, "{label}: closed");
                assert_eq!(keyboard_state(), after, "{label}: closed");
                if !after.1 {
                    set_keyboard(0.0);
                    assert_eq!(keyboard_state(), after, "{label}: keyboard down");
                }

                update_editor(|view, window, cx| view.focus_first_text_block(window, cx));
                assert_eq!(
                    keyboard_state(),
                    (true, true),
                    "{label}: editing starts again"
                );
            }
        }
    }

    #[test]
    fn passive_dock_keeps_keyboard_down_after_focused_sheet_input_stops_rendering() {
        struct InputView(ui::FocusHandle);

        impl Render for InputView {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().track_focus(&self.0).h(px(48.0))
            }
        }

        struct SheetView {
            input: ui::Entity<InputView>,
            show_input: bool,
        }

        impl Render for SheetView {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div()
                    .h(px(52.0))
                    .when(self.show_input, |body| body.child(self.input.clone()))
            }
        }

        let (host, sheets, _, _) = open_page_with_focus_overlays();
        let sheet_id = "contrib.focus.removed_input";
        host.update(|shell, window, cx| {
            let editor = shell.page_editor_entity().expect("page editor").clone();
            editor.update(cx, |view, cx| view.focus_first_text_block(window, cx));
            WindowContributions { shell }.register_bottom_sheet(ContributedSheet {
                id: sheet_id,
                title: "Composer",
                title_in: None,
                takes_text: true,
                presentation: ContributedPresentation::FullScreen,
                visible: None,
                build: Rc::new(|_, _, cx| {
                    let input = cx.new(|cx| InputView(cx.focus_handle()));
                    cx.new(|_| SheetView {
                        input,
                        show_input: true,
                    })
                    .into()
                }),
            });
        });
        host.pump();
        assert!(editor_focus_state(&host).0);
        assert!(host.app.update(|cx| sheets.open_bottom_sheet(sheet_id, cx)));
        host.pump();

        let (sheet, input_focus) = host.update(|shell, window, cx| {
            let sheet = shell
                .contributions
                .active_sheet
                .as_ref()
                .expect("active sheet")
                .view
                .clone()
                .downcast::<SheetView>()
                .expect("sheet view");
            let input_focus = sheet.read(cx).input.read(cx).0.clone();
            window.focus(&input_focus, cx);
            assert!(shell.contrib_sheet_focus.contains_focused(window, cx));
            (sheet, input_focus)
        });
        host.app.update(|cx| {
            sheet.update(cx, |view, cx| {
                view.show_input = false;
                cx.notify();
            });
        });
        host.pump();
        host.update(|shell, window, cx| {
            assert_eq!(window.focused(cx), Some(input_focus));
            assert!(!shell.contrib_sheet_focus.contains_focused(window, cx));
        });

        let dock = ContributedPresentation::BottomDock {
            captures_input: false,
        };
        assert!(host.app.update(|cx| sheets.set_presentation(dock, cx)));
        host.pump();
        assert!(editor_focus_state(&host).0);
        let wants_keyboard = host.update(|shell, _, cx| {
            shell
                .page_editor_entity()
                .expect("page editor")
                .read(cx)
                .wants_software_keyboard()
        });
        assert!(
            !wants_keyboard,
            "the passive dock must keep the keyboard down"
        );
        assert!(
            host.frame_snapshot()
                .elements
                .contains_key("mobile.sheet.dock")
        );
    }

    #[test]
    fn capturing_bottom_dock_yields_to_editor_focus_and_keeps_dock_input_focus() {
        use ui::{FocusHandle, InteractiveElement as _, Styled as _, div, px};

        struct DockInputView {
            input_focus: FocusHandle,
        }

        impl ui::Render for DockInputView {
            fn render(
                &mut self,
                _window: &mut Window,
                _cx: &mut Context<Self>,
            ) -> impl IntoElement {
                div()
                    .id("contrib.dock.input")
                    .track_focus(&self.input_focus)
                    .h(px(48.0))
            }
        }

        let (host, _, _, _) = open_page_with_focus_overlays();
        let dock_input_focus: std::rc::Rc<std::cell::RefCell<Option<FocusHandle>>> =
            std::rc::Rc::new(std::cell::RefCell::new(None));
        let dock_input_slot = std::rc::Rc::clone(&dock_input_focus);
        let sheets = host.update(|shell, _, cx| {
            let mut slots = WindowContributions { shell };
            slots.register_bottom_sheet(ContributedSheet {
                id: "contrib.focus.capturing_dock_with_input",
                title: "Dock Input",
                title_in: None,
                takes_text: true,
                presentation: ContributedPresentation::BottomDock {
                    captures_input: true,
                },
                visible: None,
                build: Rc::new(move |_, _, cx| {
                    let focus = cx.focus_handle();
                    *dock_input_slot.borrow_mut() = Some(focus.clone());
                    cx.new(|_| DockInputView { input_focus: focus }).into()
                }),
            });
            let handle = slots.sheets();
            cx.notify();
            handle
        });
        host.pump();

        for editor_focused_before_open in [true, false] {
            if editor_focused_before_open {
                host.update(|shell, window, cx| {
                    let editor = shell.page_editor_entity().expect("page editor").clone();
                    editor.update(cx, |view, cx| view.focus_first_text_block(window, cx));
                });
            } else {
                host.update(|_, window, cx| window.blur(cx));
            }
            host.pump();

            assert!(host.app.update(|cx| {
                sheets.open_bottom_sheet("contrib.focus.capturing_dock_with_input", cx)
            }));
            host.pump();
            assert!(host.update(|shell, window, cx| {
                shell.state.active_sheet == MobileSheet::Contributed
                    && shell.state.active_sheet_captures_input()
                    && shell.contrib_focus_origin.is_some()
                    && !shell
                        .page_editor_entity()
                        .expect("page editor")
                        .read(cx)
                        .editor_input_is_focused(window)
            }));

            // Focusing an input inside the capturing dock keeps the dock open.
            let inner_focus = dock_input_focus
                .borrow()
                .clone()
                .expect("dock input focus handle");
            host.update(|_, window, cx| {
                window.focus(&inner_focus, cx);
                cx.notify();
            });
            host.pump();
            assert!(host.update(|shell, window, cx| {
                shell.state.active_sheet == MobileSheet::Contributed
                    && shell.state.active_sheet_captures_input()
                    && inner_focus.is_focused(window)
                    && !shell
                        .page_editor_entity()
                        .expect("page editor")
                        .read(cx)
                        .editor_input_is_focused(window)
            }));

            // Moving focus into the embedded editor yields the dock and restores editor input.
            host.update(|shell, window, cx| {
                let editor = shell.page_editor_entity().expect("page editor").clone();
                editor.update(cx, |view, cx| view.focus_first_text_block(window, cx));
                cx.notify();
            });
            host.pump();
            let (sheet, captures_input, origin_cleared, editor_focused, wants_kb) =
                host.update(|shell, window, cx| {
                    let editor = shell.page_editor_entity().expect("page editor").read(cx);
                    (
                        shell.state.active_sheet,
                        shell.state.active_sheet_captures_input(),
                        shell.contrib_focus_origin.is_none(),
                        editor.editor_input_is_focused(window),
                        editor.wants_software_keyboard(),
                    )
                });
            assert_eq!(sheet, MobileSheet::None);
            assert!(!captures_input);
            assert!(origin_cleared);
            assert!(editor_focused);
            assert!(wants_kb);
        }
    }
}
