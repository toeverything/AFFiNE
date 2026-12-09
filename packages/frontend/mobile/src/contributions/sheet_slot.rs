//! Bottom sheet extension slot for mobile contributions, integrated with the shell's
//! `MobileSheet` presentation and `MobileBackCoordinator` back stack.

use std::{cell::RefCell, rc::Rc};

use ui::{AnyView, App, Context, WeakEntity};

use super::{DocScope, LiveEditorState};
use crate::{Locale, MobileSheet, MobileShellView, views::ContribFocusSync};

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
        let reduce_motion = cx.reduce_motion();
        entity.update(cx, |shell, cx| {
            if shell.contributions.sheet(sheet.id).is_none() {
                return false;
            }
            let now_ms = shell.now_ms(cx);
            let prev_captured = shell.state.active_sheet_captures_input();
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
            } else if prev_captured {
                shell.contrib_focus_sync = ContribFocusSync::Release;
            }
            shell.contributions.active_sheet = Some(ActiveContributedSheet {
                id: sheet.id,
                title: sheet.title,
                title_in: sheet.title_in,
                takes_text: sheet.takes_text,
                presentation,
                bound_local_commits,
                last_seen_keyboard_h,
                view,
                on_sub_overlay_cancel: None,
            });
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
            cx.notify();
            true
        })
    }

    /// Switch the presentation strategy of the active contributed overlay in place (for example,
    /// from [`ContributedPresentation::FullScreen`] to a non-capturing
    /// [`ContributedPresentation::BottomDock`]).
    ///
    /// When switching from an input-capturing presentation to `captures_input: false`, clears
    /// sub-overlay state and schedules focus release before the non-capturing dock renders.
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
                if prev.captures_input() {
                    shell.contrib_focus_sync = ContribFocusSync::Release;
                }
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
        } else if let Some(active) = self.contributions.active_sheet.as_ref() {
            self.state.contrib_sheet_title = Some(active.title(self.state.locale()));
            self.state.contrib_sheet_presentation = active.presentation;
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

    /// Cloned view of the active or closing contributed bottom sheet.
    pub(crate) fn contributed_sheet_view(&self) -> Option<AnyView> {
        self.contributions
            .active_sheet
            .as_ref()
            .map(|sheet| sheet.view.clone())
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
        contributions::{WindowContributions, tests::MobileTestHost},
    };

    struct StubOverlayView {
        id: &'static str,
        height: f32,
    }

    impl Render for StubOverlayView {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .id(self.id)
                .snapshot(self.id, Some("mobile.shell.root"))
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
        let host = MobileTestHost::open(None, Some(base_insets.clone()));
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
}
