//! Editor actions contributed to mobile `PlaygroundView` surfaces (`SlashMenu`,
//! `EmptyParagraph`, `CodeBlockToolbar`, `ImageBlockToolbar`, `EdgelessSelection`, and `KeyboardToolbar`).

use std::rc::Rc;

use blocksuite_playground_doc::read::BlockContent;
use playground::{
    FormFactor, HostAction, HostActionEvent, HostActionHandler, HostActionSurface, HostActions,
};
use ui::{App, Context, EntityId, WeakEntity};

use super::{DocScope, LiveMobileEditor, MobileEditorHandle, MobileEditors};
use crate::{Locale, MobileSheet, MobileShellView};

pub(crate) const EDGELESS_SELECTION_A11Y_PREFIX: &str = "edgeless_selection_action:";
pub(crate) const EDGELESS_SELECTION_CONTRIB_BOTTOM_PX: f32 = 80.0;
pub(crate) const EDGELESS_SELECTION_CONTRIB_BTN_HEIGHT_PX: f32 = 44.0;
pub(crate) const EDGELESS_SELECTION_CONTRIB_BORDER_PX: f32 = 1.0;
pub(crate) const EDGELESS_SELECTION_CONTRIB_TOP_INSET_PX: f32 = EDGELESS_SELECTION_CONTRIB_BOTTOM_PX
    + EDGELESS_SELECTION_CONTRIB_BTN_HEIGHT_PX
    + 2.0 * EDGELESS_SELECTION_CONTRIB_BORDER_PX;

pub(crate) fn edgeless_selection_a11y_id(action_id: &str) -> String {
    format!("{EDGELESS_SELECTION_A11Y_PREFIX}{action_id}")
}

/// An action contributed to one or more embedded mobile editor surfaces.
#[derive(Clone)]
pub struct MobileEditorAction {
    /// Action descriptor whose `id` must start with [`super::CONTRIBUTED_ID_PREFIX`].
    pub action: HostAction,
    /// Optional localized label overriding `action.label` for the active shell language.
    pub label_in: Option<fn(Locale) -> &'static str>,
    /// Optional localized Slash row subtitle overriding `action.description`.
    pub description_in: Option<fn(Locale) -> &'static str>,
    /// Optional localized Slash group heading overriding `action.group`.
    pub group_in: Option<fn(Locale) -> &'static str>,
    /// Editor surfaces where this action appears.
    pub surfaces: Vec<HostActionSurface>,
    /// Optional visibility predicate for the active document scope. `None` shows it for every
    /// document.
    pub visible: Option<Rc<dyn Fn(&DocScope, &App) -> bool>>,
    /// Runs outside shell and editor updates when the user triggers this action.
    pub run: Rc<dyn Fn(&MobileEditorHandle, &HostActionEvent, &mut App)>,
}

impl MobileEditorAction {
    pub(crate) fn shows(&self, scope: &DocScope, cx: &App) -> bool {
        self.visible
            .as_ref()
            .is_none_or(|visible| visible(scope, cx))
    }

    pub(crate) fn has_surface(&self, surface: HostActionSurface) -> bool {
        self.surfaces.contains(&surface)
    }

    pub fn label(&self, locale: Locale) -> &'static str {
        self.label_in.map_or(self.action.label, |f| f(locale))
    }

    pub(crate) fn resolved_host_action(&self, locale: Locale) -> HostAction {
        let mut action = self.action;
        if let Some(f) = self.label_in {
            action.label = f(locale);
        }
        if let Some(f) = self.description_in {
            action.description = f(locale);
        }
        if let Some(f) = self.group_in {
            action.group = f(locale);
        }
        action
    }
}

#[derive(Clone)]
pub(crate) struct BoundEditorActions {
    editor: WeakEntity<playground::PlaygroundView>,
    editor_id: EntityId,
    visit_seq: u64,
    page_generation: u64,
    actions_revision: u64,
    scope: DocScope,
    epoch: Option<u64>,
    locale: Locale,
    readonly: bool,
    visible: Vec<bool>,
}

impl BoundEditorActions {
    fn matches(
        &self,
        live: &LiveMobileEditor,
        page_generation: u64,
        actions_revision: u64,
        epoch: Option<u64>,
        locale: Locale,
        visible: &[bool],
    ) -> bool {
        self.editor_id == live.editor_id
            && self.visit_seq == live.visit_seq
            && self.page_generation == page_generation
            && self.actions_revision == actions_revision
            && self.epoch == epoch
            && self.locale == locale
            && self.readonly == live.readonly
            && self.scope == live.scope
            && self.visible.as_slice() == visible
    }
}

#[derive(Clone)]
struct CapturedTarget {
    editor_id: EntityId,
    visit_seq: u64,
    page_generation: u64,
    scope: DocScope,
    epoch: Option<u64>,
}

impl MobileShellView {
    pub(crate) fn scope_epoch(&self, scope: &DocScope) -> Option<u64> {
        scope
            .account
            .as_ref()
            .and_then(|account| self.state.cloud.session_epoch_for(account))
    }

    fn clear_bound_editor_actions(&mut self, cx: &mut Context<Self>) {
        if let Some(bound) = self.contributions.bound_editor_actions.take()
            && let Some(editor) = bound.editor.upgrade()
        {
            editor.update(cx, |view, cx| {
                view.set_host_actions(HostActions::default(), None);
                if view.set_host_bottom_inset(0.0) {
                    cx.notify();
                }
            });
        }
    }

    /// Sync live editor state, editor host actions, and the single per-frame visible Phone
    /// Edgeless selection action list before rendering. Clears stale bindings and visible lists
    /// even when the contribution registry becomes empty.
    #[doc(hidden)]
    pub fn sync_contributions_for_frame(&mut self, cx: &mut Context<Self>) {
        if self.contributions.is_empty() {
            self.contributions
                .visible_edgeless_selection_actions
                .clear();
            self.state.contrib_edgeless_selection_a11y.clear();
            if self.contributions.live.borrow().editor.is_some() {
                self.contributions.live.borrow_mut().editor = None;
            }
            self.clear_bound_editor_actions(cx);
            return;
        }
        self.sync_live_editor();
        self.sync_editor_actions(cx);
    }

    /// Rebind `PlaygroundView::set_host_actions` when the mounted editor entity, visit, page
    /// generation, registration revision, visible action set, or shell language changes, and
    /// populate the single per-frame visible Phone Edgeless selection action list for UI and
    /// accessibility. Does zero per-frame allocations on steady frames and clears stale state
    /// when actions hide or unregister.
    pub(crate) fn sync_editor_actions(&mut self, cx: &mut Context<Self>) {
        self.contributions
            .visible_edgeless_selection_actions
            .clear();
        self.state.contrib_edgeless_selection_a11y.clear();
        if self.contributions.editor_actions.is_empty() {
            self.clear_bound_editor_actions(cx);
            return;
        }
        let (editor, page_generation, locale, epoch, unchanged) = {
            let live_ref = self.contributions.live.borrow();
            let Some(live) = live_ref.editor.as_ref() else {
                drop(live_ref);
                self.clear_bound_editor_actions(cx);
                return;
            };
            if live.readonly {
                drop(live_ref);
                self.clear_bound_editor_actions(cx);
                return;
            }
            let Some(editor) = live.editor.upgrade() else {
                drop(live_ref);
                self.clear_bound_editor_actions(cx);
                return;
            };
            let page_generation = editor.read(cx).page_generation();
            let locale = self.state.locale();
            let epoch = live
                .scope
                .account
                .as_ref()
                .and_then(|account| self.state.cloud.session_epoch_for(account));
            self.contributions.editor_actions_visible_buf.clear();
            for action in &self.contributions.editor_actions {
                self.contributions
                    .editor_actions_visible_buf
                    .push(action.shows(&live.scope, cx));
            }
            let unchanged = self
                .contributions
                .bound_editor_actions
                .as_ref()
                .is_some_and(|bound| {
                    bound.matches(
                        live,
                        page_generation,
                        self.contributions.editor_actions_revision,
                        epoch,
                        locale,
                        &self.contributions.editor_actions_visible_buf,
                    )
                });
            (editor, page_generation, locale, epoch, unchanged)
        };

        if !unchanged {
            let (editor_id, visit_seq, readonly, scope) = {
                let live_ref = self.contributions.live.borrow();
                let Some(live) = live_ref.editor.as_ref() else {
                    return;
                };
                (
                    live.editor_id,
                    live.visit_seq,
                    live.readonly,
                    live.scope.clone(),
                )
            };
            let previous_editor = self
                .contributions
                .bound_editor_actions
                .as_ref()
                .filter(|bound| bound.editor_id != editor_id)
                .and_then(|bound| bound.editor.upgrade());
            if let Some(old_editor) = previous_editor {
                old_editor.update(cx, |view, cx| {
                    view.set_host_actions(HostActions::default(), None);
                    if view.set_host_bottom_inset(0.0) {
                        cx.notify();
                    }
                });
            }
            let actions = &self.contributions.editor_actions;
            let visible_buf = &self.contributions.editor_actions_visible_buf;
            let collect_surface = |surface: HostActionSurface| -> Vec<HostAction> {
                actions
                    .iter()
                    .zip(visible_buf.iter())
                    .filter(|(action, shown)| **shown && action.has_surface(surface))
                    .map(|(action, _)| action.resolved_host_action(locale))
                    .collect()
            };
            let host_actions = HostActions {
                format_toolbar: Vec::new(),
                keyboard_toolbar: collect_surface(HostActionSurface::KeyboardToolbar),
                slash_menu: collect_surface(HostActionSurface::SlashMenu),
                empty_paragraph: collect_surface(HostActionSurface::EmptyParagraph)
                    .into_iter()
                    .next(),
                edgeless_selection: collect_surface(HostActionSurface::EdgelessSelection),
                code_block_toolbar: collect_surface(HostActionSurface::CodeBlockToolbar),
                image_block_toolbar: collect_surface(HostActionSurface::ImageBlockToolbar),
            };
            let has_any = !host_actions.keyboard_toolbar.is_empty()
                || !host_actions.slash_menu.is_empty()
                || host_actions.empty_paragraph.is_some()
                || !host_actions.edgeless_selection.is_empty()
                || !host_actions.code_block_toolbar.is_empty()
                || !host_actions.image_block_toolbar.is_empty();

            if let Some(bound) = self.contributions.bound_editor_actions.as_mut() {
                bound.editor = editor.downgrade();
                bound.editor_id = editor_id;
                bound.visit_seq = visit_seq;
                bound.page_generation = page_generation;
                bound.actions_revision = self.contributions.editor_actions_revision;
                bound.scope = scope.clone();
                bound.epoch = epoch;
                bound.locale = locale;
                bound.readonly = readonly;
                bound.visible.clear();
                bound.visible.extend_from_slice(visible_buf);
            } else {
                self.contributions.bound_editor_actions = Some(BoundEditorActions {
                    editor: editor.downgrade(),
                    editor_id,
                    visit_seq,
                    page_generation,
                    actions_revision: self.contributions.editor_actions_revision,
                    scope: scope.clone(),
                    epoch,
                    locale,
                    readonly,
                    visible: visible_buf.clone(),
                });
            }
            #[cfg(test)]
            {
                self.contributions.editor_actions_rebinds += 1;
            }
            let handler: Option<HostActionHandler> = has_any.then(|| {
                let shell = cx.weak_entity();
                let target = CapturedTarget {
                    editor_id,
                    visit_seq,
                    page_generation,
                    scope,
                    epoch,
                };
                let handler: HostActionHandler = Rc::new(move |event, cx| {
                    run_mobile_editor_action(&shell, &target, event, cx);
                });
                handler
            });
            editor.update(cx, |view, _| view.set_host_actions(host_actions, handler));
        }

        let show_phone_edgeless_contrib = self.state.page_doc_id().is_some_and(|doc_id| {
            !self.state.doc_by_id(doc_id).is_some_and(|d| d.trashed)
                && !self.state.page_readonly(doc_id)
                && self.state.page_view_mode(doc_id) == crate::state::DocMode::Edgeless
        }) && {
            let view = editor.read(cx);
            view.form_factor() == FormFactor::Phone && view.has_editable_edgeless_selection()
        };
        if show_phone_edgeless_contrib {
            for (idx, (action, &shown)) in self
                .contributions
                .editor_actions
                .iter()
                .zip(self.contributions.editor_actions_visible_buf.iter())
                .enumerate()
            {
                if shown && action.has_surface(HostActionSurface::EdgelessSelection) {
                    self.contributions
                        .visible_edgeless_selection_actions
                        .push(idx);
                    self.state
                        .contrib_edgeless_selection_a11y
                        .push((action.action.id, action.label(locale)));
                }
            }
        }
        let bottom_inset = if self
            .contributions
            .visible_edgeless_selection_actions
            .is_empty()
        {
            0.0
        } else {
            EDGELESS_SELECTION_CONTRIB_TOP_INSET_PX
        };
        editor.update(cx, |view, cx| {
            if view.set_host_bottom_inset(bottom_inset) {
                cx.notify();
            }
        });
    }

    pub(crate) fn sync_editor_keyboard_toolbar(
        &mut self,
        editor: Option<&ui::Entity<playground::PlaygroundView>>,
        keyboard_height: f32,
        viewport_width: f32,
        suppressed: bool,
        window: &ui::Window,
        cx: &mut Context<Self>,
    ) {
        self.state.contrib_editor_keyboard_a11y.clear();
        self.state.page_session.keyboard_toolbar_visible = editor.is_some_and(|editor| {
            editor.update(cx, |view, cx| {
                view.set_host_keyboard_toolbar_suppressed(suppressed);
                let visible = view.sync_host_keyboard(keyboard_height, viewport_width, window, cx);
                self.state.contrib_editor_keyboard_a11y.extend(
                    view.overlays()
                        .keyboard_toolbar_host_actions()
                        .iter()
                        .map(|action| (action.id, action.label)),
                );
                visible
            })
        });
    }

    /// Trigger a Phone Edgeless selection host action through the embedded editor's standard
    /// Edgeless host-action dispatch path.
    pub(crate) fn dispatch_edgeless_selection_action(
        &mut self,
        id: &'static str,
        cx: &mut Context<Self>,
    ) {
        let Some(editor) = self.page_editor_entity().cloned() else {
            return;
        };
        editor.update(cx, |view, cx| {
            view.dispatch_edgeless_host_action(id, cx);
        });
    }
}

fn run_mobile_editor_action(
    shell: &WeakEntity<MobileShellView>,
    target: &CapturedTarget,
    event: HostActionEvent,
    cx: &mut App,
) {
    let Some(entity) = shell.upgrade() else {
        return;
    };
    let (visible, run, editors) = {
        let view = entity.read(cx);
        if view.public_view.is_some()
            || (view.state.active_sheet != MobileSheet::None
                && view.state.active_sheet_captures_input())
        {
            return;
        }
        let Some(live) = view.live_editor() else {
            return;
        };
        if live.readonly
            || live.editor_id != target.editor_id
            || live.visit_seq != target.visit_seq
            || live.scope != target.scope
            || live.scope.doc_id != event.page_id
            || view.scope_epoch(&live.scope) != target.epoch
            || !view.workspace_is_accessible(&live.scope)
        {
            return;
        }
        let Some(editor_entity) = live.editor.upgrade() else {
            return;
        };
        if editor_entity.read(cx).page_generation() != target.page_generation {
            return;
        }
        let Some(action) = view
            .contributions
            .editor_actions
            .iter()
            .find(|action| action.action.id == event.id && action.has_surface(event.surface))
        else {
            return;
        };
        (
            action.visible.clone(),
            action.run.clone(),
            MobileEditors::new(shell.clone(), view.contributions.live.clone()),
        )
    };
    if !visible.as_ref().is_none_or(|f| f(&target.scope, cx)) {
        return;
    }
    let Some(editor) = editors.active(cx) else {
        return;
    };
    if editor.scope() != &target.scope {
        return;
    }
    let Ok(selection) = editor.selection_snapshot(cx) else {
        return;
    };
    if selection.readonly
        || (selection.composing && event.surface != HostActionSurface::KeyboardToolbar)
    {
        return;
    }
    match event.surface {
        HostActionSurface::CodeBlockToolbar => {
            let Some(block_id) = event.block_id.as_deref() else {
                return;
            };
            let Ok(snapshot) = editor.read_page(cx) else {
                return;
            };
            let is_code = snapshot
                .block(block_id)
                .is_some_and(|node| matches!(node.content, BlockContent::Code { .. }));
            if !is_code {
                return;
            }
        }
        HostActionSurface::ImageBlockToolbar => {
            let Some(block_id) = event.block_id.as_deref() else {
                return;
            };
            let Ok(snapshot) = editor.read_page(cx) else {
                return;
            };
            let is_image = snapshot
                .block(block_id)
                .is_some_and(|node| matches!(node.content, BlockContent::Image { .. }));
            if !is_image {
                return;
            }
        }
        HostActionSurface::EdgelessSelection => {
            if !selection.edgeless || selection.edgeless_selection.is_empty() {
                return;
            }
        }
        HostActionSurface::SlashMenu
        | HostActionSurface::EmptyParagraph
        | HostActionSurface::KeyboardToolbar => {}
        HostActionSurface::FormatToolbar => return,
    }
    run(&editor, &event, cx);
}

#[cfg(test)]
mod tests {
    use std::{
        cell::{Cell, RefCell},
        rc::Rc,
    };

    use playground::{HostAction, HostActionEvent, HostActionSurface};
    use ui::{Context, IntoElement, Render, Styled, Window, div, point, prelude::*, px};

    use super::*;
    use crate::{
        ContributedPresentation, ContributedSheet, WindowContributions,
        contributions::tests::MobileTestHost, state::DocMode,
    };

    const KEYBOARD_ACTION: &str = "contrib.sample_keyboard";
    const KEYBOARD_BUTTON: &str = "overlay.keyboard_toolbar.contrib.sample_keyboard";

    fn keyboard_toolbar_host(
        locale: Locale,
        received: Rc<RefCell<Vec<HostActionEvent>>>,
    ) -> (MobileTestHost, String, String) {
        use playground::overlays::{ActiveSelection, OverlayEvent};

        let host = MobileTestHost::open(None, Some(ui::WindowInsets::default()));
        let doc_id = host.update(|shell, _, cx| {
            shell.state.settings.locale = locale;
            let id = shell.state.active_workspace().docs[0].id.clone();
            shell.state.open_document(&id, 0.0);
            shell.state.set_page_view_mode(&id, DocMode::Page, 0.0);
            WindowContributions { shell }.add_editor_action(MobileEditorAction {
                action: sample_host_action(KEYBOARD_ACTION),
                label_in: None,
                description_in: None,
                group_in: None,
                surfaces: vec![HostActionSurface::KeyboardToolbar],
                visible: None,
                run: Rc::new(move |_, event, _| received.borrow_mut().push(event.clone())),
            });
            cx.notify();
            id
        });
        host.pump();
        let block_id = host.update(|shell, window, cx| {
            let editor = shell.page_editor_entity().expect("editor").clone();
            let block_id = editor
                .read(cx)
                .shared_page_snapshot()
                .expect("page")
                .root
                .as_ref()
                .expect("root")
                .children[0]
                .children[0]
                .id
                .clone();
            editor.update(cx, |view, cx| {
                view.dispatch_overlay(
                    OverlayEvent::SetSelection(Some(ActiveSelection::caret(&block_id, 0))),
                    window,
                    cx,
                );
            });
            block_id
        });
        host.pump();
        (host, doc_id, block_id)
    }

    #[test]
    fn editor_actions_keyboard_toolbar_focus_survives_repaint() {
        let (host, _, _) = keyboard_toolbar_host(Locale::En, Rc::default());
        host.update(|shell, _, cx| {
            assert!(shell.perform_a11y_action(KEYBOARD_ACTION, crate::MobileA11yAction::Focus, cx));
        });
        for _ in 0..2 {
            host.pump();
            host.update(|shell, _, _| {
                assert!(shell.published_a11y_tree().nodes[KEYBOARD_ACTION].focused);
            });
        }
    }

    #[test]
    fn editor_actions_are_registered_non_sheet_actions() {
        let (host, _, _) = keyboard_toolbar_host(Locale::En, Rc::default());
        host.update(|shell, _, _| {
            assert!(
                shell
                    .contributions
                    .is_registered_non_sheet_action(KEYBOARD_ACTION)
            );
            assert!(
                !shell
                    .contributions
                    .is_registered_non_sheet_action("contrib.unknown")
            );
        });
    }

    #[test]
    fn editor_actions_passive_dock_hides_keyboard_toolbar_on_screen_and_in_semantics() {
        const TOOLBAR: &str = "overlay.keyboard_toolbar";
        let (host, _, _) = keyboard_toolbar_host(Locale::En, Rc::default());
        let sheets = host.update(|shell, _, _| {
            let mut contrib = WindowContributions { shell };
            contrib.register_bottom_sheet(ContributedSheet {
                id: "contrib.sample_dock",
                title: "Sample Dock",
                title_in: None,
                takes_text: false,
                presentation: ContributedPresentation::BottomDock {
                    captures_input: false,
                },
                visible: None,
                build: Rc::new(|_, _, cx| cx.new(|_| StubDockView).into()),
            });
            contrib.sheets()
        });
        let assert_visible = |visible| {
            let frame = host.frame_snapshot();
            assert_eq!(frame.elements.contains_key(TOOLBAR), visible);
            assert_eq!(frame.elements.contains_key(KEYBOARD_BUTTON), visible);
            host.update(|shell, _, _| {
                assert_eq!(
                    shell
                        .published_a11y_tree()
                        .nodes
                        .contains_key(KEYBOARD_ACTION),
                    visible
                );
            });
        };
        assert_visible(true);
        assert!(
            host.app
                .update(|cx| sheets.open_bottom_sheet("contrib.sample_dock", cx))
        );
        host.pump();
        assert!(
            host.frame_snapshot()
                .elements
                .contains_key("mobile.sheet.dock")
        );
        assert_visible(false);
        host.update(|shell, _, cx| {
            assert!(!shell.perform_a11y_action(
                KEYBOARD_ACTION,
                crate::MobileA11yAction::Activate,
                cx
            ));
            assert!(!shell.perform_a11y_action(
                KEYBOARD_ACTION,
                crate::MobileA11yAction::Focus,
                cx
            ));
        });
    }

    #[test]
    fn editor_actions_keyboard_toolbar_mirrors_and_activates() {
        use playground::overlays::{ActiveSelection, KeyboardToolbarAction, OverlayEvent};

        const ID: &str = KEYBOARD_ACTION;
        const BUTTON: &str = KEYBOARD_BUTTON;
        const DISMISS: &str = "overlay.keyboard_toolbar.dismiss";

        for locale in [Locale::En, Locale::Ar] {
            let received = Rc::new(RefCell::new(Vec::new()));
            let (host, doc_id, block_id) = keyboard_toolbar_host(locale, received.clone());
            let dispatch = |event| {
                host.update(|shell, window, cx| {
                    shell
                        .page_editor_entity()
                        .expect("editor")
                        .clone()
                        .update(cx, |view, cx| {
                            view.dispatch_overlay(event, window, cx);
                        });
                });
                host.pump();
            };
            let frame = host.frame_snapshot();
            let button = frame.elements[BUTTON].bounds;
            let dismiss = frame.elements[DISMISS].bounds;
            assert_eq!((button.width, button.height), (44.0, 44.0));
            assert_eq!(button.x > dismiss.x, locale.is_rtl());
            host.update(|shell, _, _| {
                let node = &shell.published_a11y_tree().nodes[ID];
                assert!((node.bounds.x - button.x).abs() <= 1.0);
                assert!((node.bounds.y - button.y).abs() <= 1.0);
                assert_eq!((node.bounds.width, node.bounds.height), (44.0, 44.0));
            });

            dispatch(OverlayEvent::KeyboardToolbarScroll(if locale.is_rtl() {
                92.0
            } else {
                -92.0
            }));
            assert!(host.update(|shell, _, cx| {
                shell
                    .page_editor_entity()
                    .expect("editor")
                    .read(cx)
                    .overlays()
                    .keyboard_toolbar_strip_scroll()
                    > 0.0
            }));
            assert_eq!(host.frame_snapshot().elements[DISMISS].bounds, dismiss);
            assert_eq!(host.frame_snapshot().elements[BUTTON].bounds, button);

            host.headless
                .simulate_click(point(px(button.x + 22.0), px(button.y + 22.0)));
            host.pump();
            assert_eq!(received.borrow().len(), 1);

            dispatch(OverlayEvent::KeyboardToolbar(
                KeyboardToolbarAction::ToggleMorePanel,
            ));
            assert!(host.update(|shell, _, cx| {
                shell
                    .page_editor_entity()
                    .expect("editor")
                    .read(cx)
                    .overlays()
                    .keyboard_toolbar_active_panel()
                    .is_some()
            }));
            assert!(host.update(|shell, _, cx| {
                shell.perform_a11y_action(ID, crate::MobileA11yAction::Activate, cx)
            }));
            host.pump();
            assert_eq!(received.borrow().len(), 2);
            assert!(host.update(|shell, _, cx| {
                shell
                    .page_editor_entity()
                    .expect("editor")
                    .read(cx)
                    .overlays()
                    .keyboard_toolbar_active_panel()
                    .is_none()
            }));
            for event in received.borrow().iter() {
                assert_eq!(event.id, ID);
                assert_eq!(event.surface, HostActionSurface::KeyboardToolbar);
                assert_eq!(event.page_id, doc_id);
                assert_eq!(event.block_id.as_deref(), Some(block_id.as_str()));
            }
            dispatch(OverlayEvent::SetSelection(Some(ActiveSelection {
                block_id: block_id.clone(),
                start_utf16: 0,
                end_utf16: 4,
            })));
            let sub = host.frame_snapshot();
            let button = sub.elements[BUTTON].bounds;
            let back = sub.elements["overlay.keyboard_toolbar.back"].bounds;
            let gap = if locale.is_rtl() {
                back.x - button.x - button.width
            } else {
                button.x - back.x - back.width
            };
            assert_eq!(gap, 2.0);
            assert_eq!(sub.elements[DISMISS].bounds, dismiss);
            host.update(|shell, _, cx| {
                let node = &shell.published_a11y_tree().nodes[ID];
                assert!((node.bounds.x - button.x).abs() <= 1.0);
                assert!((node.bounds.y - button.y).abs() <= 1.0);
                assert!(shell.perform_a11y_action(ID, crate::MobileA11yAction::Activate, cx));
            });
            host.pump();
            assert_eq!(received.borrow().len(), 3);
        }
    }

    struct StubDockView;

    impl Render for StubDockView {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().w_full().h(px(180.0))
        }
    }

    fn sample_host_action(id: &'static str) -> HostAction {
        HostAction {
            id,
            label: "Sample Action",
            description: "Neutral sample action",
            group: "Sample",
            icon: "edit",
            keywords: &["sample"],
            show_label: true,
            accent: false,
            icon_svg: None,
        }
    }

    #[test]
    fn edgeless_zoom_invariant_under_bottom_dock_and_changes_on_zoom() {
        let editors_slot: Rc<RefCell<Option<MobileEditors>>> = Rc::default();
        let sheets_slot: Rc<RefCell<Option<crate::SheetHandle>>> = Rc::default();
        let host = MobileTestHost::open(None, None);
        {
            let editors_slot = editors_slot.clone();
            let sheets_slot = sheets_slot.clone();
            host.update(move |shell, _, _| {
                let mut contrib = WindowContributions { shell };
                contrib.register_bottom_sheet(ContributedSheet {
                    id: "contrib.sample_dock",
                    title: "Sample Dock",
                    title_in: None,
                    takes_text: false,
                    presentation: ContributedPresentation::BottomDock {
                        captures_input: false,
                    },
                    visible: None,
                    build: Rc::new(|_, _, cx| cx.new(|_| StubDockView).into()),
                });
                *editors_slot.borrow_mut() = Some(contrib.editors());
                *sheets_slot.borrow_mut() = Some(contrib.sheets());
            });
        }
        let editors = editors_slot.borrow().clone().expect("editors");
        let sheets = sheets_slot.borrow().clone().expect("sheets");

        // Open a document in Page mode first: edgeless_zoom and edgeless_viewport_bounds return None.
        let doc_id = host.update(|shell, _, cx| {
            let id = shell.state.active_workspace().docs[0].id.clone();
            shell.state.open_document(&id, 0.0);
            shell.state.set_page_view_mode(&id, DocMode::Page, 0.0);
            cx.notify();
            id
        });
        host.pump();
        host.app.update(|cx| {
            let handle = editors.active(cx).expect("active page handle");
            assert_eq!(handle.edgeless_zoom(cx), None);
            assert_eq!(handle.edgeless_viewport_bounds(cx), None);
        });

        // Switch to Edgeless mode and verify real camera zoom & viewport bounds.
        host.update(|shell, _, cx| {
            shell
                .state
                .set_page_view_mode(&doc_id, DocMode::Edgeless, 0.0);
            cx.notify();
        });
        host.pump();
        let (z0, bounds0) = host.app.update(|cx| {
            let handle = editors.active(cx).expect("active edgeless handle");
            let z = handle.edgeless_zoom(cx).expect("edgeless zoom");
            let b = handle
                .edgeless_viewport_bounds(cx)
                .expect("edgeless viewport bounds");
            assert!(z > 0.0);
            assert!(b[2] > 0.0 && b[3] > 0.0);
            (z, b)
        });

        // Opening a BottomDock shortens the embedded canvas height, but camera zoom stays invariant.
        host.app.update(|cx| {
            assert!(sheets.open_bottom_sheet("contrib.sample_dock", cx));
        });
        host.pump();
        let (z1, bounds1) = host.app.update(|cx| {
            let handle = editors.active(cx).expect("edgeless handle with dock");
            (
                handle.edgeless_zoom(cx).expect("zoom with dock"),
                handle
                    .edgeless_viewport_bounds(cx)
                    .expect("bounds with dock"),
            )
        });
        assert!(
            (z1 - z0).abs() < 1e-6,
            "opening BottomDock must not alter edgeless_zoom: before={z0} after={z1}"
        );
        assert!(
            bounds1[3] < bounds0[3],
            "BottomDock should shorten visible world viewport height: before={} after={}",
            bounds0[3],
            bounds1[3]
        );

        // Zooming the Edgeless camera does change edgeless_zoom.
        host.update(|shell, _, cx| {
            let editor = shell.page_editor_entity().expect("editor").clone();
            editor.update(cx, |view, cx| {
                view.set_edgeless_zoom(2.0, cx);
            });
        });
        host.pump();
        let z2 = host.app.update(|cx| {
            editors
                .active(cx)
                .expect("edgeless handle after zoom")
                .edgeless_zoom(cx)
                .expect("zoom after camera update")
        });
        assert!(
            (z2 - z0).abs() > 0.1,
            "camera zoom change must be reflected by edgeless_zoom: before={z0} after={z2}"
        );
    }

    #[test]
    fn editor_action_surfaces_guards_and_phone_edgeless_immersive_entry() {
        use blocksuite_playground_doc::schema::{BlockSpec, ParagraphType};
        use ui::{Application, Bounds, HeadlessPlatform, WindowBounds, WindowOptions, size};
        use ui_tokens::ThemeMode;

        use crate::{Locale, seed_showcase_state};

        let visible_flag = Rc::new(Cell::new(true));
        let received: Rc<RefCell<Vec<(HostActionSurface, Option<String>)>>> = Rc::default();
        let header_clicks = Rc::new(Cell::new(0usize));
        let host = MobileTestHost::open(None, None);
        {
            let visible_flag = visible_flag.clone();
            let received = received.clone();
            let header_clicks = header_clicks.clone();
            host.update(move |shell, _, _| {
                let mut contrib = WindowContributions { shell };
                contrib.add_header_action(crate::HeaderAction {
                    id: "contrib.sample_action",
                    label: "Header Sample",
                    label_in: None,
                    icon: ui_tokens::icons::INFORMATION,
                    surface: crate::HeaderActionSurface::Page,
                    visible: None,
                    run: Rc::new(move |_, _| {
                        header_clicks.set(header_clicks.get() + 1);
                    }),
                });
                contrib.add_editor_action(MobileEditorAction {
                    action: sample_host_action("contrib.sample_action"),
                    label_in: None,
                    description_in: None,
                    group_in: None,
                    surfaces: vec![
                        HostActionSurface::SlashMenu,
                        HostActionSurface::EmptyParagraph,
                        HostActionSurface::CodeBlockToolbar,
                        HostActionSurface::ImageBlockToolbar,
                        HostActionSurface::EdgelessSelection,
                    ],
                    visible: Some(Rc::new(move |_, _| visible_flag.get())),
                    run: Rc::new(move |_handle, event: &HostActionEvent, _| {
                        received
                            .borrow_mut()
                            .push((event.surface, event.block_id.clone()));
                    }),
                });
            });
        }

        // Open a writable Page document and insert a code block and an image block.
        let doc_id = host.update(|shell, _, cx| {
            let id = shell.state.active_workspace().docs[0].id.clone();
            shell.state.open_document(&id, 0.0);
            shell.state.set_page_view_mode(&id, DocMode::Page, 0.0);
            cx.notify();
            id
        });
        host.pump();
        host.update(|shell, _, cx| {
            let editor = shell.page_editor_entity().expect("editor").clone();
            editor.update(cx, |view, cx| {
                let note_id = view
                    .shared_page_snapshot()
                    .and_then(|snap| {
                        snap.root.as_ref().and_then(|r| {
                            r.children.iter().find_map(|c| {
                                matches!(c.content, BlockContent::Note { .. }).then(|| c.id.clone())
                            })
                        })
                    })
                    .expect("note id");
                view.edit_page(cx, move |session| {
                    session.add_block(
                        "sample-para",
                        BlockSpec::Paragraph {
                            paragraph_type: ParagraphType::Text,
                            text: String::new(),
                        },
                        Some(&note_id),
                        None,
                        10,
                    )?;
                    session.add_block(
                        "sample-code",
                        BlockSpec::Code {
                            language: Some("rust".into()),
                            text: "fn main() {}".into(),
                            caption: String::new(),
                        },
                        Some(&note_id),
                        None,
                        11,
                    )?;
                    session.add_block(
                        "sample-img",
                        BlockSpec::Image {
                            source_id: "blob-1".into(),
                            caption: String::new(),
                            width: 100.0,
                            height: 100.0,
                            xywh: None,
                        },
                        Some(&note_id),
                        None,
                        12,
                    )?;
                    Ok(())
                })
                .expect("seed blocks");
            });
        });
        host.pump();

        // Table-driven surface & block-type dispatch checks on Page mode.
        let (shell_weak, base_target) = host.update(|shell, _, cx| {
            let live = shell.live_editor().expect("live editor");
            let editor = live.editor.upgrade().expect("editor");
            let page_generation = editor.read(cx).page_generation();
            let epoch = shell.scope_epoch(&live.scope);
            (
                cx.weak_entity(),
                CapturedTarget {
                    editor_id: live.editor_id,
                    visit_seq: live.visit_seq,
                    page_generation,
                    scope: live.scope,
                    epoch,
                },
            )
        });
        let surface_cases = [
            (HostActionSurface::SlashMenu, Some("sample-para"), true),
            (HostActionSurface::EmptyParagraph, Some("sample-para"), true),
            (
                HostActionSurface::CodeBlockToolbar,
                Some("sample-code"),
                true,
            ),
            (
                HostActionSurface::CodeBlockToolbar,
                Some("sample-para"),
                false,
            ),
            (HostActionSurface::CodeBlockToolbar, None, false),
            (
                HostActionSurface::ImageBlockToolbar,
                Some("sample-img"),
                true,
            ),
            (
                HostActionSurface::ImageBlockToolbar,
                Some("sample-code"),
                false,
            ),
            (HostActionSurface::ImageBlockToolbar, None, false),
            (HostActionSurface::FormatToolbar, Some("sample-para"), false),
        ];
        for (surface, block_id, expected_ok) in surface_cases {
            let before = received.borrow().len();
            host.app.update(|cx| {
                run_mobile_editor_action(
                    &shell_weak,
                    &base_target,
                    HostActionEvent {
                        id: "contrib.sample_action",
                        surface,
                        page_id: doc_id.clone(),
                        block_id: block_id.map(str::to_owned),
                        anchor: Bounds::default(),
                    },
                    cx,
                );
            });
            assert_eq!(
                received.borrow().len() == before + 1,
                expected_ok,
                "surface={surface:?} block_id={block_id:?} expected_ok={expected_ok}"
            );
        }

        // Table-driven stale-target, readonly, and input-capturing sheet guards.
        let mut bad_visit = base_target.clone();
        bad_visit.visit_seq = bad_visit.visit_seq.wrapping_add(1);
        let mut bad_gen = base_target.clone();
        bad_gen.page_generation = bad_gen.page_generation.wrapping_add(1);
        let mut bad_epoch = base_target.clone();
        bad_epoch.epoch = Some(999);
        for (label, target) in [
            ("stale_visit", bad_visit),
            ("stale_generation", bad_gen),
            ("stale_epoch", bad_epoch),
        ] {
            let before = received.borrow().len();
            host.app.update(|cx| {
                run_mobile_editor_action(
                    &shell_weak,
                    &target,
                    HostActionEvent {
                        id: "contrib.sample_action",
                        surface: HostActionSurface::SlashMenu,
                        page_id: doc_id.clone(),
                        block_id: Some("sample-para".into()),
                        anchor: Bounds::default(),
                    },
                    cx,
                );
            });
            assert_eq!(received.borrow().len(), before, "guard {label} must reject");
        }

        // Input-capturing sheet and readonly page must both reject dispatch.
        host.update(|shell, _, _| {
            shell.state.active_sheet = MobileSheet::DocActions;
        });
        let before = received.borrow().len();
        host.app.update(|cx| {
            run_mobile_editor_action(
                &shell_weak,
                &base_target,
                HostActionEvent {
                    id: "contrib.sample_action",
                    surface: HostActionSurface::SlashMenu,
                    page_id: doc_id.clone(),
                    block_id: Some("sample-para".into()),
                    anchor: Bounds::default(),
                },
                cx,
            );
        });
        assert_eq!(
            received.borrow().len(),
            before,
            "capturing sheet must reject"
        );
        host.update(|shell, _, _| {
            shell.state.active_sheet = MobileSheet::None;
            assert!(shell.state.toggle_page_readonly());
        });
        host.app.update(|cx| {
            run_mobile_editor_action(
                &shell_weak,
                &base_target,
                HostActionEvent {
                    id: "contrib.sample_action",
                    surface: HostActionSurface::SlashMenu,
                    page_id: doc_id.clone(),
                    block_id: Some("sample-para".into()),
                    anchor: Bounds::default(),
                },
                cx,
            );
        });
        assert_eq!(received.borrow().len(), before, "readonly page must reject");
        host.update(|shell, _, _| {
            assert!(shell.state.toggle_page_readonly());
            assert!(!shell.state.page_readonly(&doc_id));
        });

        // IME composition (`selection.composing`) must reject dispatch, and clearing it restores dispatch.
        host.update(|shell, window, cx| {
            let editor = shell.page_editor_entity().expect("editor").clone();
            editor.update(cx, |view, cx| {
                use ui::EntityInputHandler;
                view.focus_first_text_block(window, cx);
                view.replace_and_mark_text_in_range(None, "ni", None, window, cx);
                assert!(
                    view.editor_selection(cx).expect("selection").composing,
                    "precondition: IME composition must be active"
                );
            });
        });
        let before_ime = received.borrow().len();
        host.app.update(|cx| {
            run_mobile_editor_action(
                &shell_weak,
                &base_target,
                HostActionEvent {
                    id: "contrib.sample_action",
                    surface: HostActionSurface::SlashMenu,
                    page_id: doc_id.clone(),
                    block_id: Some("sample-para".into()),
                    anchor: Bounds::default(),
                },
                cx,
            );
        });
        assert_eq!(
            received.borrow().len(),
            before_ime,
            "active IME composition must reject editor action dispatch"
        );
        host.update(|shell, window, cx| {
            let editor = shell.page_editor_entity().expect("editor").clone();
            editor.update(cx, |view, cx| {
                use ui::EntityInputHandler;
                view.unmark_text(window, cx);
            });
        });

        // Cloud account access guards (`Sealed` / `SignedOut`) and same-account re-sign-in epoch
        // rebinding: old epoch must be rejected, and `sync_editor_actions` must rebind on epoch bump.
        {
            use affine_client::AccountAccess;
            use affine_store::{AccountScope, CanonicalOrigin};

            let cloud_scope = AccountScope {
                origin: CanonicalOrigin::parse("https://cloud.example.com").expect("origin"),
                user_id: "user-reauth".into(),
            };
            let (orig_endpoint, orig_account_id) = host.update(|shell, _, cx| {
                let ws = shell.state.active_workspace_mut();
                let orig = (
                    ws.scope.server_endpoint.clone(),
                    ws.scope.account_id.clone(),
                );
                ws.summary.is_cloud = true;
                ws.scope.server_endpoint = "https://cloud.example.com".into();
                ws.scope.account_id = "user-reauth".into();
                shell.state.cloud.accounts.insert(
                    cloud_scope.clone(),
                    crate::state::MobileAccountInfo {
                        scope: cloud_scope.clone(),
                        display_name: "Lin".into(),
                        email: "lin@example.com".into(),
                        server_id: "srv-cloud".into(),
                        plan_label: String::new(),
                        access: AccountAccess::Active,
                    },
                );
                shell
                    .state
                    .cloud
                    .account_session_epochs
                    .insert(cloud_scope.clone(), 1);
                shell.sync_live_editor();
                shell.sync_editor_actions(cx);
                orig
            });

            let old_cloud_target = host.update(|shell, _, cx| {
                let live = shell.live_editor().expect("live cloud editor");
                let editor = live.editor.upgrade().expect("editor");
                CapturedTarget {
                    editor_id: live.editor_id,
                    visit_seq: live.visit_seq,
                    page_generation: editor.read(cx).page_generation(),
                    scope: live.scope.clone(),
                    epoch: shell.scope_epoch(&live.scope),
                }
            });
            assert_eq!(old_cloud_target.epoch, Some(1));

            for (label, access) in [
                ("sealed", AccountAccess::Sealed),
                ("signed_out", AccountAccess::SignedOut),
            ] {
                host.update(|shell, _, _| {
                    shell
                        .state
                        .cloud
                        .accounts
                        .get_mut(&cloud_scope)
                        .expect("cloud account")
                        .access = access;
                });
                let before_acc = received.borrow().len();
                host.app.update(|cx| {
                    run_mobile_editor_action(
                        &shell_weak,
                        &old_cloud_target,
                        HostActionEvent {
                            id: "contrib.sample_action",
                            surface: HostActionSurface::SlashMenu,
                            page_id: doc_id.clone(),
                            block_id: Some("sample-para".into()),
                            anchor: Bounds::default(),
                        },
                        cx,
                    );
                });
                assert_eq!(
                    received.borrow().len(),
                    before_acc,
                    "cloud account {label} must reject editor action dispatch"
                );
            }

            // Re-sign-in bumps session epoch from 1 -> 2 on the same mounted editor.
            host.update(|shell, _, cx| {
                shell
                    .state
                    .cloud
                    .accounts
                    .get_mut(&cloud_scope)
                    .expect("cloud account")
                    .access = AccountAccess::Active;
                shell
                    .state
                    .cloud
                    .account_session_epochs
                    .insert(cloud_scope.clone(), 2);
                shell.sync_editor_actions(cx);
            });
            // Old captured target (epoch 1) is rejected.
            let before_reauth = received.borrow().len();
            host.app.update(|cx| {
                run_mobile_editor_action(
                    &shell_weak,
                    &old_cloud_target,
                    HostActionEvent {
                        id: "contrib.sample_action",
                        surface: HostActionSurface::SlashMenu,
                        page_id: doc_id.clone(),
                        block_id: Some("sample-para".into()),
                        anchor: Bounds::default(),
                    },
                    cx,
                );
            });
            assert_eq!(
                received.borrow().len(),
                before_reauth,
                "stale epoch 1 target must be rejected after re-sign-in"
            );
            // Fresh dispatch through the rebound PlaygroundView handler succeeds with epoch 2.
            host.update(|shell, _, cx| {
                shell
                    .state
                    .set_page_view_mode(&doc_id, DocMode::Edgeless, 0.0);
                shell.state.settings.enable_mobile_edgeless_editing = true;
                cx.notify();
            });
            host.pump();
            host.update(|shell, _, cx| {
                let editor = shell.page_editor_entity().expect("editor").clone();
                editor.update(cx, |view, cx| {
                    let first_id = view
                        .shared_page_snapshot()
                        .and_then(|snap| {
                            snap.root
                                .as_ref()
                                .and_then(|r| r.children.first())
                                .map(|n| n.id.clone())
                        })
                        .unwrap_or_else(|| "note-1".to_owned());
                    view.edgeless_set_selection(vec![first_id], cx);
                });
                shell.dispatch_edgeless_selection_action("contrib.sample_action", cx);
            });
            host.pump();
            assert_eq!(
                received.borrow().len(),
                before_reauth + 1,
                "rebound handler after epoch bump must dispatch cleanly"
            );

            // Restore local workspace for subsequent Edgeless strip & a11y checks.
            host.update(|shell, _, cx| {
                let ws = shell.state.active_workspace_mut();
                ws.summary.is_cloud = false;
                ws.scope.server_endpoint = orig_endpoint.clone();
                ws.scope.account_id = orig_account_id.clone();
                shell.state.cloud.accounts.clear();
                shell.state.cloud.account_session_epochs.clear();
                shell.state.set_page_view_mode(&doc_id, DocMode::Page, 0.0);
                shell.sync_live_editor();
                shell.sync_editor_actions(cx);
                cx.notify();
            });
            host.pump();
        }

        // Switch to writable Edgeless mode, select an element, and verify >= 44pt Phone entry + a11y.
        host.update(|shell, _, cx| {
            shell.state.settings.enable_mobile_edgeless_editing = true;
            shell
                .state
                .set_page_view_mode(&doc_id, DocMode::Edgeless, 0.0);
            cx.notify();
        });
        host.pump();
        host.update(|shell, _, cx| {
            let editor = shell.page_editor_entity().expect("editor").clone();
            editor.update(cx, |view, cx| {
                let first_id = view
                    .shared_page_snapshot()
                    .and_then(|snap| {
                        snap.root
                            .as_ref()
                            .and_then(|r| r.children.first())
                            .map(|n| n.id.clone())
                    })
                    .unwrap_or_else(|| "note-1".to_owned());
                view.edgeless_set_selection(vec![first_id], cx);
            });
            cx.notify();
        });
        host.pump();

        let edgeless_a11y_id = edgeless_selection_a11y_id("contrib.sample_action");
        let btn_bounds = host.update(|shell, window, _| {
            let snap = window.frame_snapshot();
            assert!(
                snap.elements
                    .contains_key("mobile.edgeless_selection.contrib"),
                "Phone Edgeless selection strip must mount when selection is non-empty"
            );
            assert!(
                shell
                    .published_a11y_tree
                    .nodes
                    .contains_key("contrib.sample_action"),
                "same-ID Page HeaderAction must remain published under its own node ID"
            );
            let a11y_node = shell
                .published_a11y_tree
                .nodes
                .get(edgeless_a11y_id.as_str())
                .expect("Phone Edgeless selection button must be published in AccessibilityTree");
            assert_eq!(a11y_node.role, affine_client::AccessibilityRole::Button);
            assert_eq!(a11y_node.name, "Sample Action");
            snap.elements[edgeless_a11y_id.as_str()].bounds
        });
        assert!(
            btn_bounds.width >= 44.0 && btn_bounds.height >= 44.0,
            "Phone Edgeless selection button must be >= 44pt: {:?}",
            btn_bounds
        );
        let before = received.borrow().len();
        host.headless.simulate_click(point(
            px(btn_bounds.x + btn_bounds.width / 2.0),
            px(btn_bounds.y + btn_bounds.height / 2.0),
        ));
        host.pump();
        assert_eq!(received.borrow().len(), before + 1);
        assert_eq!(
            received.borrow().last().unwrap().0,
            HostActionSurface::EdgelessSelection
        );

        // Activating the same-ID Page HeaderAction and the surface-scoped Phone Edgeless a11y
        // node must dispatch each callback independently without collision.
        let before_header = header_clicks.get();
        let before_a11y = received.borrow().len();
        let header_activated = host.update(|shell, _, cx| {
            shell.perform_a11y_action(
                "contrib.sample_action",
                crate::MobileA11yAction::Activate,
                cx,
            )
        });
        assert!(
            header_activated,
            "Page HeaderAction a11y node must be activatable"
        );
        host.pump();
        assert_eq!(
            header_clicks.get(),
            before_header + 1,
            "activating header node must invoke HeaderAction once"
        );
        assert_eq!(
            received.borrow().len(),
            before_a11y,
            "activating header node must not invoke EdgelessSelection action"
        );

        let activated = host.update(|shell, _, cx| {
            shell.perform_a11y_action(
                edgeless_a11y_id.as_str(),
                crate::MobileA11yAction::Activate,
                cx,
            )
        });
        assert!(activated, "Phone Edgeless a11y node must be activatable");
        host.pump();
        assert_eq!(
            received.borrow().len(),
            before_a11y + 1,
            "activating surface-scoped Edgeless node must invoke EdgelessSelection action once"
        );
        assert_eq!(
            header_clicks.get(),
            before_header + 1,
            "activating surface-scoped Edgeless node must not invoke HeaderAction"
        );

        // Clearing the Edgeless selection removes the semantic accessibility node.
        host.update(|shell, _, cx| {
            let editor = shell.page_editor_entity().expect("editor").clone();
            editor.update(cx, |view, cx| view.edgeless_set_selection(Vec::new(), cx));
            cx.notify();
        });
        host.pump();
        host.update(|shell, _, _| {
            assert!(
                !shell
                    .published_a11y_tree
                    .nodes
                    .contains_key(edgeless_a11y_id.as_str()),
                "clearing Edgeless selection must remove Phone Edgeless a11y node"
            );
        });

        // Re-select, then verify hiding the last visible action removes the Phone Edgeless strip.
        host.update(|shell, _, cx| {
            let editor = shell.page_editor_entity().expect("editor").clone();
            editor.update(cx, |view, cx| {
                let first_id = view
                    .shared_page_snapshot()
                    .and_then(|snap| {
                        snap.root
                            .as_ref()
                            .and_then(|r| r.children.first())
                            .map(|n| n.id.clone())
                    })
                    .unwrap_or_else(|| "note-1".to_owned());
                view.edgeless_set_selection(vec![first_id], cx);
            });
            cx.notify();
        });
        host.pump();
        visible_flag.set(false);
        host.update(|_, _, cx| cx.notify());
        host.pump();
        let has_strip = host.update(|_, window, _| {
            window
                .frame_snapshot()
                .elements
                .contains_key("mobile.edgeless_selection.contrib")
        });
        assert!(
            !has_strip,
            "hiding the last visible action must unmount the Phone Edgeless strip"
        );

        // Phone landscape immersive Edgeless (667x375, content_w < 720 -> FormFactor::Phone,
        // chrome hidden): supplemental selection entry mounts and is clickable.
        let land_received: Rc<RefCell<usize>> = Rc::default();
        let land_received_c = land_received.clone();
        let platform = HeadlessPlatform::new(667, 375, 2.0);
        let state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-09");
        let win_slot: Rc<RefCell<Option<ui::WindowHandle<MobileShellView>>>> = Rc::default();
        let win_out = win_slot.clone();
        let app = Application::with_platform(platform.clone()).run_embedded(move |cx| {
            crate::register_mobile_fonts(cx).expect("fonts");
            let bounds = Bounds::new(point(px(0.0), px(0.0)), size(px(667.0), px(375.0)));
            let win = cx
                .open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(bounds)),
                        ..WindowOptions::default()
                    },
                    move |_, cx| {
                        cx.new(|cx| {
                            let mut shell = MobileShellView::new(state, cx);
                            shell.state.settings.enable_mobile_edgeless_editing = true;
                            let id = shell.state.active_workspace().docs[0].id.clone();
                            shell.state.open_document(&id, 0.0);
                            shell.state.set_page_view_mode(&id, DocMode::Edgeless, 0.0);
                            let mut contrib = WindowContributions { shell: &mut shell };
                            contrib.add_editor_action(MobileEditorAction {
                                action: sample_host_action("contrib.sample_land"),
                                label_in: None,
                                description_in: None,
                                group_in: None,
                                surfaces: vec![HostActionSurface::EdgelessSelection],
                                visible: None,
                                run: Rc::new(move |_, _, _| {
                                    *land_received_c.borrow_mut() += 1;
                                }),
                            });
                            shell
                        })
                    },
                )
                .expect("landscape window");
            *win_out.borrow_mut() = Some(win);
        });
        let win = win_slot.borrow_mut().take().expect("win");
        let headless = platform.windows().into_iter().next().expect("headless");
        headless.request_frame();
        platform.run_until_parked();
        app.update(|cx| {
            win.update(cx, |shell, _, cx| {
                let editor = shell.page_editor_entity().expect("editor").clone();
                editor.update(cx, |view, cx| {
                    let first_id = view
                        .shared_page_snapshot()
                        .and_then(|s| {
                            s.root
                                .as_ref()
                                .and_then(|r| r.children.first())
                                .map(|n| n.id.clone())
                        })
                        .unwrap_or_else(|| "note-1".to_owned());
                    view.edgeless_set_selection(vec![first_id], cx);
                });
                cx.notify();
            })
            .unwrap();
        });
        headless.request_frame();
        platform.run_until_parked();
        let land_btn = app.update(|cx| {
            win.update(cx, |_, window, _| {
                let snap = window.frame_snapshot();
                assert!(
                    !snap.elements.contains_key("mobile.page.header"),
                    "landscape Edgeless must start with immersive chrome hidden"
                );
                snap.elements[edgeless_selection_a11y_id("contrib.sample_land").as_str()].bounds
            })
            .unwrap()
        });
        assert!(land_btn.width >= 44.0 && land_btn.height >= 44.0);
        headless.simulate_click(point(
            px(land_btn.x + land_btn.width / 2.0),
            px(land_btn.y + land_btn.height / 2.0),
        ));
        headless.request_frame();
        platform.run_until_parked();
        assert_eq!(
            *land_received.borrow(),
            1,
            "Phone Edgeless selection entry must be clickable in landscape immersive mode"
        );

        // Tablet (>= 720pt wide -> FormFactor::Tablet): editor mounts its own floating Edgeless
        // element toolbar, so mobile's supplemental Phone strip must NOT duplicate it.
        let tab_received: Rc<RefCell<usize>> = Rc::default();
        let tab_received_c = tab_received.clone();
        let tab_platform = HeadlessPlatform::new(820, 600, 2.0);
        let tab_state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-09");
        let tab_win_slot: Rc<RefCell<Option<ui::WindowHandle<MobileShellView>>>> = Rc::default();
        let tab_win_out = tab_win_slot.clone();
        let tab_app = Application::with_platform(tab_platform.clone()).run_embedded(move |cx| {
            crate::register_mobile_fonts(cx).expect("fonts");
            let bounds = Bounds::new(point(px(0.0), px(0.0)), size(px(820.0), px(600.0)));
            let win = cx
                .open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(bounds)),
                        ..WindowOptions::default()
                    },
                    move |_, cx| {
                        cx.new(|cx| {
                            let mut shell = MobileShellView::new(tab_state, cx);
                            shell.state.settings.enable_mobile_edgeless_editing = true;
                            let id = shell.state.active_workspace().docs[0].id.clone();
                            shell.state.open_document(&id, 0.0);
                            shell.state.set_page_view_mode(&id, DocMode::Edgeless, 0.0);
                            let mut contrib = WindowContributions { shell: &mut shell };
                            contrib.add_editor_action(MobileEditorAction {
                                action: sample_host_action("contrib.sample_tablet"),
                                label_in: None,
                                description_in: None,
                                group_in: None,
                                surfaces: vec![HostActionSurface::EdgelessSelection],
                                visible: None,
                                run: Rc::new(move |_, _, _| {
                                    *tab_received_c.borrow_mut() += 1;
                                }),
                            });
                            shell
                        })
                    },
                )
                .expect("tablet window");
            *tab_win_out.borrow_mut() = Some(win);
        });
        let tab_win = tab_win_slot.borrow_mut().take().expect("tab_win");
        let tab_headless = tab_platform
            .windows()
            .into_iter()
            .next()
            .expect("tab_headless");
        tab_headless.request_frame();
        tab_platform.run_until_parked();
        tab_app.update(|cx| {
            tab_win
                .update(cx, |shell, _, cx| {
                    let editor = shell.page_editor_entity().expect("editor").clone();
                    editor.update(cx, |view, cx| {
                        let first_id = view
                            .shared_page_snapshot()
                            .and_then(|s| {
                                s.root
                                    .as_ref()
                                    .and_then(|r| r.children.first())
                                    .map(|n| n.id.clone())
                            })
                            .unwrap_or_else(|| "note-1".to_owned());
                        view.edgeless_set_selection(vec![first_id], cx);
                    });
                    cx.notify();
                })
                .unwrap();
        });
        tab_headless.request_frame();
        tab_platform.run_until_parked();
        tab_app.update(|cx| {
            tab_win
                .update(cx, |shell, window, _| {
                    let snap = window.frame_snapshot();
                    assert!(
                        !snap.elements.contains_key("mobile.edgeless_selection.contrib"),
                        "Tablet (>= 720pt) must not duplicate Edgeless selection actions with Phone strip"
                    );
                    assert!(
                        !shell
                            .published_a11y_tree
                            .nodes
                            .contains_key("contrib.sample_tablet"),
                        "Tablet must not publish Phone-only supplemental Edgeless a11y node"
                    );
                })
                .unwrap();
        });
        assert_eq!(*tab_received.borrow(), 0);
    }

    #[test]
    fn steady_frame_zero_alloc_single_eval_and_edgeless_sync_consistency() {
        let host = MobileTestHost::open(None, None);
        let doc_id = host.update(|shell, _, cx| {
            shell.state.settings.enable_mobile_edgeless_editing = true;
            let id = shell.state.active_workspace().docs[0].id.clone();
            shell.state.open_document(&id, 0.0);
            shell.state.set_page_view_mode(&id, DocMode::Edgeless, 0.0);
            cx.notify();
            id
        });
        host.pump();
        let select_first = |host: &MobileTestHost| {
            host.update(|shell, _, cx| {
                let editor = shell.page_editor_entity().expect("editor").clone();
                editor.update(cx, |view, cx| {
                    let first_id = view
                        .shared_page_snapshot()
                        .and_then(|s| {
                            s.root
                                .as_ref()
                                .and_then(|r| r.children.first())
                                .map(|n| n.id.clone())
                        })
                        .unwrap_or_else(|| "note-1".to_owned());
                    view.edgeless_set_selection(vec![first_id], cx);
                });
                cx.notify();
            });
            host.pump();
        };
        select_first(&host);

        // 0 registered actions: steady frames perform zero allocations and publish no strip/a11y.
        for _ in 0..3 {
            host.update(|_, _, cx| cx.notify());
            host.pump();
        }
        host.update(|shell, window, _| {
            assert_eq!(shell.contributions.editor_actions_visible_buf.capacity(), 0);
            assert_eq!(
                shell
                    .contributions
                    .visible_edgeless_selection_actions
                    .capacity(),
                0
            );
            assert_eq!(shell.state.contrib_edgeless_selection_a11y.capacity(), 0);
            assert!(shell.contributions.bound_editor_actions.is_none());
            assert_eq!(shell.contributions.editor_actions_rebinds, 0);
            assert!(
                !window
                    .frame_snapshot()
                    .elements
                    .contains_key("mobile.edgeless_selection.contrib")
            );
            assert!(
                !shell
                    .published_a11y_tree
                    .nodes
                    .keys()
                    .any(|k| k.starts_with(EDGELESS_SELECTION_A11Y_PREFIX))
            );
        });

        // 1 registered action: steady frames do 0 rebinds, 0 buffer reallocs / scope clones,
        // and evaluate `shows()` exactly once per frame.
        let vis_a = Rc::new(Cell::new(true));
        let evals_a = Rc::new(Cell::new(0usize));
        {
            let vis_a = vis_a.clone();
            let evals_a = evals_a.clone();
            host.update(move |shell, _, cx| {
                let mut contrib = WindowContributions { shell };
                contrib.add_editor_action(MobileEditorAction {
                    action: sample_host_action("contrib.edgeless_a"),
                    label_in: None,
                    description_in: None,
                    group_in: None,
                    surfaces: vec![HostActionSurface::EdgelessSelection],
                    visible: Some(Rc::new(move |_, _| {
                        evals_a.set(evals_a.get() + 1);
                        vis_a.get()
                    })),
                    run: Rc::new(|_, _, _| {}),
                });
                cx.notify();
            });
        }
        host.pump();

        let snap_ptrs = |host: &MobileTestHost| {
            host.update(|shell, _, _| {
                let bound = shell
                    .contributions
                    .bound_editor_actions
                    .as_ref()
                    .expect("bound editor actions");
                (
                    shell.contributions.editor_actions_rebinds,
                    shell.contributions.editor_actions_visible_buf.as_ptr() as usize,
                    shell.contributions.editor_actions_visible_buf.capacity(),
                    shell
                        .contributions
                        .visible_edgeless_selection_actions
                        .as_ptr() as usize,
                    shell
                        .contributions
                        .visible_edgeless_selection_actions
                        .capacity(),
                    shell.state.contrib_edgeless_selection_a11y.as_ptr() as usize,
                    shell.state.contrib_edgeless_selection_a11y.capacity(),
                    bound.scope.doc_id.as_ptr() as usize,
                    bound.scope.workspace_id.as_ptr() as usize,
                    bound.visible.as_ptr() as usize,
                )
            })
        };
        let baseline_1 = snap_ptrs(&host);
        assert_eq!(baseline_1.0, 1, "initial registration should bind once");
        for frame in 0..5 {
            let before_evals = evals_a.get();
            host.update(|_, _, cx| cx.notify());
            host.pump();
            assert_eq!(
                evals_a.get(),
                before_evals + 1,
                "single action steady frame {frame} must evaluate shows() exactly once"
            );
            assert_eq!(
                snap_ptrs(&host),
                baseline_1,
                "single action steady frame {frame} must not rebind, reallocate buffers, or clone scope"
            );
        }

        // Multiple actions: 1 visible Edgeless, 1 hidden Edgeless, 1 Slash-only.
        let vis_b = Rc::new(Cell::new(false));
        let evals_b = Rc::new(Cell::new(0usize));
        let evals_c = Rc::new(Cell::new(0usize));
        {
            let vis_b = vis_b.clone();
            let evals_b = evals_b.clone();
            let evals_c = evals_c.clone();
            host.update(move |shell, _, cx| {
                let mut contrib = WindowContributions { shell };
                contrib.add_editor_action(MobileEditorAction {
                    action: sample_host_action("contrib.edgeless_b"),
                    label_in: None,
                    description_in: None,
                    group_in: None,
                    surfaces: vec![HostActionSurface::EdgelessSelection],
                    visible: Some(Rc::new(move |_, _| {
                        evals_b.set(evals_b.get() + 1);
                        vis_b.get()
                    })),
                    run: Rc::new(|_, _, _| {}),
                });
                contrib.add_editor_action(MobileEditorAction {
                    action: sample_host_action("contrib.slash_only"),
                    label_in: None,
                    description_in: None,
                    group_in: None,
                    surfaces: vec![HostActionSurface::SlashMenu],
                    visible: Some(Rc::new(move |_, _| {
                        evals_c.set(evals_c.get() + 1);
                        true
                    })),
                    run: Rc::new(|_, _, _| {}),
                });
                cx.notify();
            });
        }
        host.pump();

        let assert_edgeless_ui_and_a11y =
            |host: &MobileTestHost, expected_ids: &[&str], msg: &str| {
                host.update(|shell, window, _| {
                    let snap = window.frame_snapshot();
                    assert_eq!(
                        snap.elements
                            .contains_key("mobile.edgeless_selection.contrib"),
                        !expected_ids.is_empty(),
                        "{msg}: strip mount mismatch"
                    );
                    let mut ui_ids: Vec<String> = snap
                        .elements
                        .keys()
                        .filter(|k| k.starts_with(EDGELESS_SELECTION_A11Y_PREFIX))
                        .cloned()
                        .collect();
                    ui_ids.sort();
                    let mut a11y_ids: Vec<String> = shell
                        .published_a11y_tree
                        .nodes
                        .keys()
                        .filter(|k| k.starts_with(EDGELESS_SELECTION_A11Y_PREFIX))
                        .cloned()
                        .collect();
                    a11y_ids.sort();
                    let mut want: Vec<String> = expected_ids
                        .iter()
                        .map(|id| edgeless_selection_a11y_id(id))
                        .collect();
                    want.sort();
                    assert_eq!(ui_ids, want, "{msg}: UI button IDs mismatch");
                    assert_eq!(a11y_ids, want, "{msg}: A11y node IDs mismatch");
                });
            };

        assert_edgeless_ui_and_a11y(&host, &["contrib.edgeless_a"], "initial multi-action");
        let baseline_multi = snap_ptrs(&host);
        for frame in 0..4 {
            let before = (evals_a.get(), evals_b.get(), evals_c.get());
            host.update(|_, _, cx| cx.notify());
            host.pump();
            assert_eq!(
                (evals_a.get(), evals_b.get(), evals_c.get()),
                (before.0 + 1, before.1 + 1, before.2 + 1),
                "multi-action steady frame {frame} must evaluate each shows() exactly once"
            );
            assert_eq!(
                snap_ptrs(&host),
                baseline_multi,
                "multi-action steady frame {frame} must not rebind, reallocate, or clone scope"
            );
        }

        // Dynamic visibility swap and hide-all keep UI and A11y in exact lockstep.
        vis_a.set(false);
        vis_b.set(true);
        host.update(|_, _, cx| cx.notify());
        host.pump();
        assert_edgeless_ui_and_a11y(&host, &["contrib.edgeless_b"], "swapped visibility");

        vis_b.set(false);
        host.update(|_, _, cx| cx.notify());
        host.pump();
        assert_edgeless_ui_and_a11y(&host, &[], "all hidden");

        vis_a.set(true);
        host.update(|_, _, cx| cx.notify());
        host.pump();
        assert_edgeless_ui_and_a11y(&host, &["contrib.edgeless_a"], "restored action a");

        // Permission revocation (readonly) clears UI, A11y, and editor host actions/handler;
        // restoring recovers all of them.
        let active_editor =
            host.update(|shell, _, _| shell.page_editor_entity().expect("editor").clone());
        host.update(|shell, _, cx| {
            assert!(shell.state.toggle_page_readonly());
            cx.notify();
        });
        host.pump();
        assert_edgeless_ui_and_a11y(&host, &[], "readonly revoked");
        host.app.update(|cx| {
            let view = active_editor.read(cx);
            assert_eq!(
                view.host_actions(),
                &HostActions::default(),
                "readonly page must clear editor host actions"
            );
            assert!(
                !view.has_host_action_handler(),
                "readonly page must clear editor host action handler"
            );
        });
        host.update(|shell, _, cx| {
            assert!(shell.state.toggle_page_readonly());
            cx.notify();
        });
        host.pump();
        select_first(&host);
        assert_edgeless_ui_and_a11y(&host, &["contrib.edgeless_a"], "readonly lifted");
        host.app.update(|cx| {
            let view = active_editor.read(cx);
            assert!(
                !view.host_actions().edgeless_selection.is_empty(),
                "lifting readonly must rebind editor host actions"
            );
            assert!(
                view.has_host_action_handler(),
                "lifting readonly must rebind editor host action handler"
            );
        });

        // Leaving the page clears visible list, A11y nodes, and the old editor's host actions/handler.
        host.update(|shell, _, cx| {
            shell.state.route = crate::MobileRoute::Home;
            cx.notify();
        });
        host.pump();
        assert_edgeless_ui_and_a11y(&host, &[], "left page route");
        host.update(|shell, _, cx| {
            assert!(
                shell
                    .contributions
                    .visible_edgeless_selection_actions
                    .is_empty()
            );
            assert!(shell.state.contrib_edgeless_selection_a11y.is_empty());
            assert!(shell.contributions.bound_editor_actions.is_none());
            let view = active_editor.read(cx);
            assert_eq!(
                view.host_actions(),
                &HostActions::default(),
                "leaving page must clear old editor host actions"
            );
            assert!(
                !view.has_host_action_handler(),
                "leaving page must clear old editor host action handler"
            );
        });

        // Re-open page, re-select, then unregister the last action so `contributions.is_empty()`
        // becomes true: stale UI, visible list, binding, editor host actions/handler, and A11y
        // must all be cleared.
        host.update(|shell, _, cx| {
            shell.state.open_document(&doc_id, 0.0);
            shell
                .state
                .set_page_view_mode(&doc_id, DocMode::Edgeless, 0.0);
            cx.notify();
        });
        host.pump();
        select_first(&host);
        let editor_before_clear =
            host.update(|shell, _, _| shell.page_editor_entity().expect("editor").clone());
        assert_edgeless_ui_and_a11y(&host, &["contrib.edgeless_a"], "re-opened page");

        host.update(|shell, _, cx| {
            shell.contributions.editor_actions.clear();
            assert!(
                shell.contributions.is_empty(),
                "precondition: clearing last action leaves contributions empty"
            );
            cx.notify();
        });
        host.pump();
        assert_edgeless_ui_and_a11y(&host, &[], "last action unregistered");
        host.update(|shell, _, cx| {
            assert!(
                shell
                    .contributions
                    .visible_edgeless_selection_actions
                    .is_empty()
            );
            assert!(shell.state.contrib_edgeless_selection_a11y.is_empty());
            assert!(shell.contributions.bound_editor_actions.is_none());
            let view = editor_before_clear.read(cx);
            assert_eq!(
                view.host_actions(),
                &HostActions::default(),
                "unregistering last action must clear editor host actions"
            );
            assert!(
                !view.has_host_action_handler(),
                "unregistering last action must clear editor host action handler"
            );
        });

        // Leaving the page and then clearing the registry must leave zero residual host actions/handler.
        host.update(|shell, _, cx| {
            let mut contrib = WindowContributions { shell };
            contrib.add_editor_action(MobileEditorAction {
                action: sample_host_action("contrib.edgeless_leave_clear"),
                label_in: None,
                description_in: None,
                group_in: None,
                surfaces: vec![HostActionSurface::EdgelessSelection],
                visible: None,
                run: Rc::new(|_, _, _| {}),
            });
            cx.notify();
        });
        host.pump();
        let editor_before_leave =
            host.update(|shell, _, _| shell.page_editor_entity().expect("editor").clone());
        host.app.update(|cx| {
            assert!(editor_before_leave.read(cx).has_host_action_handler());
        });
        host.update(|shell, _, cx| {
            shell.state.route = crate::MobileRoute::Home;
            shell.contributions.editor_actions.clear();
            cx.notify();
        });
        host.pump();
        host.app.update(|cx| {
            let view = editor_before_leave.read(cx);
            assert_eq!(
                view.host_actions(),
                &HostActions::default(),
                "leaving page and clearing registry must clear old editor host actions"
            );
            assert!(
                !view.has_host_action_handler(),
                "leaving page and clearing registry must clear old editor host action handler"
            );
        });
    }

    #[test]
    fn phone_edgeless_selection_host_action_renders_once_and_toolbar_clears_contrib_bar() {
        const ACTION_ID: &str = "contrib.edgeless_dedup";
        const TOOLBAR_ID: &str = "chrome.edgeless_element_toolbar";
        const CONTRIB_BAR_ID: &str = "mobile.edgeless_selection.contrib";

        let host = MobileTestHost::open(None, None);
        host.update(|shell, _, cx| {
            shell.state.settings.enable_mobile_edgeless_editing = true;
            let id = shell.state.active_workspace().docs[0].id.clone();
            shell.state.open_document(&id, 0.0);
            shell.state.set_page_view_mode(&id, DocMode::Edgeless, 0.0);
            let mut contrib = WindowContributions { shell };
            contrib.add_editor_action(MobileEditorAction {
                action: sample_host_action(ACTION_ID),
                label_in: None,
                description_in: None,
                group_in: None,
                surfaces: vec![HostActionSurface::EdgelessSelection],
                visible: None,
                run: Rc::new(|_, _, _| {}),
            });
            cx.notify();
        });
        host.pump();

        host.update(|shell, _, cx| {
            let editor = shell.page_editor_entity().expect("editor").clone();
            editor.update(cx, |view, cx| {
                let first_id = view
                    .shared_page_snapshot()
                    .and_then(|s| {
                        s.root
                            .as_ref()
                            .and_then(|r| r.children.first())
                            .map(|n| n.id.clone())
                    })
                    .unwrap_or_else(|| "note-1".to_owned());
                view.edgeless_set_selection(vec![first_id], cx);
            });
            cx.notify();
        });
        host.pump();

        host.update(|_, window, _| {
            let snap = window.frame_snapshot();
            let contrib_bar = snap
                .elements
                .get(CONTRIB_BAR_ID)
                .expect("mobile.edgeless_selection.contrib should mount on Phone selection");
            let toolbar = snap
                .elements
                .get(TOOLBAR_ID)
                .expect("chrome.edgeless_element_toolbar should mount on writable Phone selection");
            assert!(
                snap.elements
                    .contains_key(&edgeless_selection_a11y_id(ACTION_ID)),
                "contributed action should render inside mobile.edgeless_selection.contrib"
            );
            assert!(
                !snap
                    .elements
                    .contains_key(&format!("{TOOLBAR_ID}.{ACTION_ID}")),
                "Phone element toolbar must not duplicate contributed EdgelessSelection action"
            );
            let matches: Vec<&String> = snap
                .elements
                .keys()
                .filter(|k| k.contains(ACTION_ID))
                .collect();
            assert_eq!(
                matches.len(),
                1,
                "contributed EdgelessSelection action must appear exactly once per frame: {matches:?}"
            );
            assert!(
                toolbar.bounds.y + toolbar.bounds.height <= contrib_bar.bounds.y + 0.5,
                "element toolbar ({:?}) must stay strictly above mobile.edgeless_selection.contrib ({:?})",
                toolbar.bounds,
                contrib_bar.bounds
            );
        });
    }

    #[test]
    fn phone_edgeless_selection_host_bottom_inset_lifts_toolbar_and_more_menu_above_contrib_bar() {
        const ACTION_ID: &str = "contrib.edgeless_inset_check";
        const TOOLBAR_ID: &str = "chrome.edgeless_element_toolbar";
        const MORE_BTN_ID: &str = "chrome.edgeless_element_toolbar.more";
        const MORE_MENU_ID: &str = "chrome.edgeless_element_toolbar.more_menu";
        const CONTRIB_BAR_ID: &str = "mobile.edgeless_selection.contrib";

        let host = MobileTestHost::open(None, None);
        host.update(|shell, _, cx| {
            shell.state.settings.enable_mobile_edgeless_editing = true;
            let id = shell.state.active_workspace().docs[0].id.clone();
            shell.state.open_document(&id, 0.0);
            shell.state.set_page_view_mode(&id, DocMode::Edgeless, 0.0);
            cx.notify();
        });
        host.pump();

        host.update(|shell, _, cx| {
            let editor = shell.page_editor_entity().expect("editor").clone();
            editor.update(cx, |view, cx| {
                let first_id = view
                    .shared_page_snapshot()
                    .and_then(|s| {
                        s.root
                            .as_ref()
                            .and_then(|r| r.children.first())
                            .map(|n| n.id.clone())
                    })
                    .unwrap_or_else(|| "note-1".to_owned());
                view.edgeless_set_selection(vec![first_id], cx);
            });
            cx.notify();
        });
        host.pump();

        // Pan the camera so the selected element sits near the bottom of the canvas, where
        // `chrome.edgeless_element_toolbar` would collide with the bottom inset unless lifted.
        let sel_y = host.update(|_, window, _| {
            window
                .frame_snapshot()
                .elements
                .get("edgeless.selection_box")
                .expect("edgeless.selection_box should mount")
                .bounds
                .y
        });
        host.update(|shell, _, cx| {
            let editor = shell.page_editor_entity().expect("editor").clone();
            editor.update(cx, |view, cx| {
                let cam = view.edgeless_camera();
                let delta_screen_y = 700.0 - sel_y;
                view.set_edgeless_camera(
                    cam.pan_x,
                    cam.pan_y - delta_screen_y / cam.zoom,
                    cam.zoom,
                    cx,
                );
            });
            cx.notify();
        });
        host.pump();

        let baseline_toolbar = host.update(|_, window, _| {
            let snap = window.frame_snapshot();
            assert!(
                !snap.elements.contains_key(CONTRIB_BAR_ID),
                "contrib bar must be absent before registering EdgelessSelection action"
            );
            snap.elements
                .get(TOOLBAR_ID)
                .expect("chrome.edgeless_element_toolbar should mount on Phone selection")
                .bounds
        });

        host.update(|shell, _, cx| {
            let mut contrib = WindowContributions { shell };
            contrib.add_editor_action(MobileEditorAction {
                action: sample_host_action(ACTION_ID),
                label_in: None,
                description_in: None,
                group_in: None,
                surfaces: vec![HostActionSurface::EdgelessSelection],
                visible: None,
                run: Rc::new(|_, _, _| {}),
            });
            cx.notify();
        });
        host.pump();

        let (contrib_bounds, lifted_toolbar, more_btn_bounds) = host.update(|_, window, _| {
            let snap = window.frame_snapshot();
            let contrib_bar = snap
                .elements
                .get(CONTRIB_BAR_ID)
                .expect("mobile.edgeless_selection.contrib should mount when action is registered")
                .bounds;
            let toolbar = snap
                .elements
                .get(TOOLBAR_ID)
                .expect("chrome.edgeless_element_toolbar should stay mounted with contrib bar")
                .bounds;
            let more_btn = snap
                .elements
                .get(MORE_BTN_ID)
                .expect("chrome.edgeless_element_toolbar.more should mount")
                .bounds;
            (contrib_bar, toolbar, more_btn)
        });

        // On Phone, `zoom_bar` already caps `baseline_toolbar` around `y = 614`, while
        // `EDGELESS_SELECTION_CONTRIB_TOP_INSET_PX` (`126px`) is tighter (`y = 613`), so
        // `set_host_bottom_inset` must strictly lift the toolbar above `baseline_toolbar`.
        assert!(
            lifted_toolbar.y < baseline_toolbar.y,
            "set_host_bottom_inset must strictly lift element toolbar: baseline={baseline_toolbar:?} lifted={lifted_toolbar:?}"
        );
        assert!(
            lifted_toolbar.y + lifted_toolbar.height <= contrib_bounds.y + 0.5,
            "lifted toolbar ({lifted_toolbar:?}) must clear contrib bar ({contrib_bounds:?})"
        );

        let more_center = ui::point(
            px(more_btn_bounds.x + more_btn_bounds.width * 0.5),
            px(more_btn_bounds.y + more_btn_bounds.height * 0.5),
        );
        host.headless.simulate_click(more_center);
        host.pump();

        host.update(|_, window, _| {
            let snap = window.frame_snapshot();
            let more_menu = snap
                .elements
                .get(MORE_MENU_ID)
                .expect("chrome.edgeless_element_toolbar.more_menu should open on More click")
                .bounds;
            // With `lifted_toolbar` above `contrib_bounds.y`, `More` opens into the free space
            // above the toolbar so `more_menu` also stays strictly clear of `contrib_bounds.y`.
            assert!(
                more_menu.y + more_menu.height <= contrib_bounds.y + 0.5,
                "More menu ({more_menu:?}) must stay clear above contrib bar ({contrib_bounds:?})"
            );
        });
    }
}
