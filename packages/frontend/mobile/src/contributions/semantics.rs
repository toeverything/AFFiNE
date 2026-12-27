//! Same-frame accessibility semantics collection and action dispatch for contributed sheets.
//!
//! A contributed root view gets a [`SheetSemantics`] handle from [`super::SheetHandle::semantics`]
//! inside `ContributedSheet::build`. It attaches [`SheetSemantics::node`] probes as zero-paint
//! children of its `.relative()` elements during its own `render`.
//!
//! Contract: emit probes only from the root view returned by `ContributedSheet::build`, never
//! from an independent child `Entity` view or inside a `.cached()` subtree. A single root render
//! provides one complete semantic snapshot for the active sheet instance.

use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    rc::Rc,
};

use affine_client::{
    AccessibilityBounds, AccessibilityNode, AccessibilityRole, AccessibilityState,
};
use ui::{
    AbsoluteLength, AnyElement, AnyView, App, Bounds, Context, DefiniteLength, Edges, Element,
    ElementId, EntityId, GlobalElementId, InspectorElementId, IntoElement, LayoutId, Length,
    Pixels, Position, SharedString, Style, View, ViewElement, WeakEntity, Window,
};

use super::CONTRIBUTED_ID_PREFIX;
use crate::{MobileA11yAction, MobileSheet, MobileShellView, a11y::CONTRIBUTED_TITLE_A11Y_ID};

/// One semantic node that a contributed view publishes for the frame it paints.
#[derive(Clone)]
pub struct SemanticNode {
    pub role: AccessibilityRole,
    pub name: SharedString,
    pub value: Option<SharedString>,
    pub state: AccessibilityState,
    /// Runs on `Activate`. `None` gives a node that only takes accessibility focus.
    pub on_activate: Option<Rc<dyn Fn(&mut Window, &mut App)>>,
}

struct StagedSemanticNode {
    instance_id: u64,
    id: SharedString,
    node: SemanticNode,
    bounds: AccessibilityBounds,
}

struct PublishedSemanticAction {
    disabled: bool,
    on_activate: Option<Rc<dyn Fn(&mut Window, &mut App)>>,
}

#[derive(Default)]
pub(crate) struct SemanticsCollector {
    shell_rendering: bool,
    root_rendered_instance: Option<u64>,
    splice_flush_queued: bool,
    shell: Option<WeakEntity<MobileShellView>>,
    staged: Vec<StagedSemanticNode>,
    published_instance: Option<u64>,
    published_nodes: Vec<AccessibilityNode>,
    published: HashMap<String, PublishedSemanticAction>,
}

impl SemanticsCollector {
    pub(super) fn with_shell(shell: WeakEntity<MobileShellView>) -> Self {
        Self {
            shell: Some(shell),
            ..Self::default()
        }
    }
}

pub(crate) type SemanticsSlot = Rc<RefCell<Option<SemanticsCollector>>>;

/// Handle that lets a contributed sheet instance publish semantic nodes for the current frame.
#[derive(Clone)]
pub struct SheetSemantics {
    instance_id: u64,
    slot: SemanticsSlot,
}

impl SheetSemantics {
    pub(super) fn new(instance_id: u64, slot: SemanticsSlot) -> Self {
        Self { instance_id, slot }
    }

    /// Return a zero-paint child that records `node` with its parent's clipped bounds at prepaint.
    ///
    /// Emit probes only from the root view returned by `ContributedSheet::build`, and keep them
    /// out of `.cached()` subtrees and independent child `Entity` views.
    pub fn node(&self, id: impl Into<SharedString>, node: SemanticNode) -> impl IntoElement {
        SemanticProbe {
            instance_id: self.instance_id,
            id: id.into(),
            node: Some(node),
            slot: self.slot.clone(),
        }
    }
}

/// Wraps a contributed root view so the collector sees every real root render, including zero-probe
/// frames. Retained-view caching still reuses the subtree when the root view does not repaint.
struct TrackedSheetView {
    view: AnyView,
    instance_id: u64,
    slot: SemanticsSlot,
}

impl View for TrackedSheetView {
    fn entity_id(&self) -> Option<EntityId> {
        Some(self.view.entity_id())
    }

    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let schedule_splice_shell = {
            let mut slot = self.slot.borrow_mut();
            if let Some(collector) = slot.as_mut() {
                collector.root_rendered_instance = Some(self.instance_id);
                if !collector.shell_rendering && !collector.splice_flush_queued {
                    collector.staged.clear();
                    collector.splice_flush_queued = true;
                    collector.shell.clone()
                } else {
                    None
                }
            } else {
                None
            }
        };
        if let Some(shell) = schedule_splice_shell {
            window.defer(cx, move |_window, cx| {
                let _ = shell.update(cx, |this, _| {
                    this.flush_spliced_contributed_semantics();
                });
            });
        }
        self.view.render(window, cx)
    }
}

pub(super) fn wrap_contributed_sheet_view(
    view: AnyView,
    instance_id: u64,
    semantics: Option<&SemanticsSlot>,
) -> AnyElement {
    let Some(slot) = semantics else {
        return view.into_any_element();
    };
    ViewElement::new(TrackedSheetView {
        view,
        instance_id,
        slot: slot.clone(),
    })
    .into_any_element()
}

struct SemanticProbe {
    instance_id: u64,
    id: SharedString,
    node: Option<SemanticNode>,
    slot: SemanticsSlot,
}

impl Element for SemanticProbe {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let style = Style {
            position: Position::Absolute,
            inset: Edges::all(Length::Definite(DefiniteLength::Absolute(
                AbsoluteLength::Pixels(Pixels::ZERO),
            ))),
            ..Style::default()
        };
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        _cx: &mut App,
    ) -> Self::PrepaintState {
        let Some(node) = self.node.take() else {
            return;
        };
        if self.id.is_empty() || node.name.is_empty() || node.state.hidden {
            return;
        }
        let clipped = bounds.intersect(&window.content_mask().bounds);
        let x: f32 = clipped.origin.x.into();
        let y: f32 = clipped.origin.y.into();
        let w: f32 = clipped.size.width.into();
        let h: f32 = clipped.size.height.into();
        if !w.is_finite() || !h.is_finite() || w <= 0.0 || h <= 0.0 {
            return;
        }
        let mut slot = self.slot.borrow_mut();
        if let Some(collector) = slot.as_mut() {
            collector.staged.push(StagedSemanticNode {
                instance_id: self.instance_id,
                id: self.id.clone(),
                node,
                bounds: AccessibilityBounds {
                    x,
                    y,
                    width: w,
                    height: h,
                },
            });
        }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        _prepaint: &mut Self::PrepaintState,
        _window: &mut Window,
        _cx: &mut App,
    ) {
    }
}

impl MobileShellView {
    /// Whether `node_id` belongs to an active published contributed sheet node or to a registered
    /// contributed sheet's `"{sheet.id}:{child}"` namespace without colliding with non-sheet
    /// contributed actions.
    pub(crate) fn is_contributed_sheet_semantic_id(&self, node_id: &str) -> bool {
        if let Some(slot) = self.contributions.semantics.as_ref()
            && let Some(collector) = slot.borrow().as_ref()
            && collector.published.contains_key(node_id)
        {
            return true;
        }
        if self.published_a11y_tree.nodes.contains_key(node_id)
            && self.contributions.is_registered_non_sheet_action(node_id)
        {
            return false;
        }
        node_id.starts_with(CONTRIBUTED_ID_PREFIX)
            && self.contributions.matches_registered_sheet_prefix(node_id)
    }

    /// Clear staged contributed semantic nodes for the new frame without dropping the previous
    /// frame's published action table.
    pub(crate) fn reset_contributed_semantics(&self) {
        let Some(slot) = &self.contributions.semantics else {
            return;
        };
        if let Some(collector) = slot.borrow_mut().as_mut() {
            collector.shell_rendering = true;
            collector.root_rendered_instance = None;
            collector.splice_flush_queued = false;
            collector.staged.clear();
        }
    }

    /// Merge staged semantic nodes from the active contributed sheet instance into the frame's
    /// `AccessibilityTree` under `app.sheet.dialog`.
    pub(crate) fn merge_contributed_semantics(&mut self) {
        let Some(slot) = &self.contributions.semantics else {
            return;
        };
        let mut slot_guard = slot.borrow_mut();
        let Some(collector) = slot_guard.as_mut() else {
            return;
        };
        collector.shell_rendering = false;
        let root_rendered_instance = collector.root_rendered_instance.take();
        let staged = std::mem::take(&mut collector.staged);

        if self.state.active_sheet != MobileSheet::Contributed {
            collector.published.clear();
            collector.published_nodes.clear();
            collector.published_instance = None;
            return;
        }
        let Some(active) = self.contributions.active_sheet.as_ref() else {
            collector.published.clear();
            collector.published_nodes.clear();
            collector.published_instance = None;
            return;
        };
        if !self
            .published_a11y_tree
            .nodes
            .contains_key("app.sheet.dialog")
        {
            collector.published.clear();
            collector.published_nodes.clear();
            collector.published_instance = None;
            return;
        }

        let sheet_id = active.id;
        let active_instance = active.instance_id;
        let focused_id = self.state.focused_a11y_id.as_deref();

        // Reuse the previous frame's nodes only when the contributed root view skipped render via
        // retained caching. Refresh focus flags to match the current shell state.
        let reused_retained = root_rendered_instance != Some(active_instance)
            && staged.is_empty()
            && collector.published_instance == Some(active_instance)
            && !collector.published_nodes.is_empty();

        let mut any_focused = false;
        if reused_retained {
            for node in &mut collector.published_nodes {
                node.focused = focused_id == Some(node.id.as_str());
                if node.focused {
                    any_focused = true;
                }
            }
        } else {
            collector.published.clear();
            collector.published_nodes.clear();
            collector.published_instance = None;

            let mut seen_ids: HashSet<String> = HashSet::new();
            for entry in staged {
                if entry.instance_id != active_instance
                    || entry.id.is_empty()
                    || entry.node.name.is_empty()
                    || entry.node.state.hidden
                    || !entry.bounds.width.is_finite()
                    || !entry.bounds.height.is_finite()
                    || entry.bounds.width <= 0.0
                    || entry.bounds.height <= 0.0
                {
                    continue;
                }
                let published_id = format!("{sheet_id}:{}", entry.id);
                let focused = focused_id == Some(published_id.as_str());
                if focused {
                    any_focused = true;
                }
                collector.published.insert(
                    published_id.clone(),
                    PublishedSemanticAction {
                        disabled: entry.node.state.disabled,
                        on_activate: entry.node.on_activate,
                    },
                );
                let node = AccessibilityNode {
                    id: published_id.clone(),
                    role: entry.node.role,
                    name: entry.node.name.to_string(),
                    value: entry.node.value.map(|v| v.to_string()),
                    state: entry.node.state,
                    focused,
                    bounds: entry.bounds,
                    children: Vec::new(),
                };
                if seen_ids.insert(published_id) {
                    collector.published_nodes.push(node);
                } else if let Some(existing) = collector
                    .published_nodes
                    .iter_mut()
                    .find(|n| n.id == node.id)
                {
                    *existing = node;
                }
            }
            if !collector.published_nodes.is_empty() {
                collector.published_instance = Some(active_instance);
            }
        }

        if collector.published_nodes.is_empty() {
            return;
        }

        if any_focused {
            for node in self.published_a11y_tree.nodes.values_mut() {
                node.focused = false;
            }
        }
        let removed_title_was_focused = self
            .published_a11y_tree
            .nodes
            .remove(CONTRIBUTED_TITLE_A11Y_ID)
            .is_some_and(|node| node.focused);
        if let Some(dialog) = self.published_a11y_tree.nodes.get_mut("app.sheet.dialog") {
            dialog
                .children
                .retain(|child| child != CONTRIBUTED_TITLE_A11Y_ID);
            if removed_title_was_focused && !any_focused {
                dialog.focused = true;
            }
            for node in &collector.published_nodes {
                dialog.children.push(node.id.clone());
            }
        }
        for node in &collector.published_nodes {
            self.published_a11y_tree
                .nodes
                .insert(node.id.clone(), node.clone());
        }
    }

    /// Flush semantic updates collected when a contributed root view repainted without
    /// re-rendering `MobileShellView`.
    fn flush_spliced_contributed_semantics(&mut self) {
        let should_flush = {
            let Some(slot) = &self.contributions.semantics else {
                return;
            };
            let mut slot_guard = slot.borrow_mut();
            let Some(collector) = slot_guard.as_mut() else {
                return;
            };
            if !collector.splice_flush_queued {
                return;
            }
            collector.splice_flush_queued = false;
            true
        };
        if !should_flush {
            return;
        }

        self.republish_a11y_tree_with_contributed_semantics();
    }

    fn resolve_live_contributed_activate(
        &self,
        expected_instance: u64,
        node_id: &str,
    ) -> Option<Rc<dyn Fn(&mut Window, &mut App)>> {
        if self.state.active_sheet != MobileSheet::Contributed {
            return None;
        }
        let active = self.contributions.active_sheet.as_ref()?;
        if active.instance_id != expected_instance {
            return None;
        }
        if !self.published_a11y_tree.nodes.contains_key(node_id) {
            return None;
        }
        let slot = self.contributions.semantics.as_ref()?;
        let slot_guard = slot.borrow();
        let collector = slot_guard.as_ref()?;
        if collector.published_instance != Some(expected_instance) {
            return None;
        }
        let entry = collector.published.get(node_id)?;
        if entry.disabled {
            return None;
        }
        entry.on_activate.clone()
    }

    /// Dispatch a `Focus` or `Activate` accessibility action targeting a contributed sheet node.
    ///
    /// When `window` is `None`, the shell handles `Focus` only.
    pub(crate) fn perform_contributed_sheet_a11y_action(
        &mut self,
        node_id: &str,
        action: MobileA11yAction,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.state.active_sheet != MobileSheet::Contributed {
            return false;
        }
        let Some(active) = self.contributions.active_sheet.as_ref() else {
            return false;
        };
        if !self.published_a11y_tree.nodes.contains_key(node_id) {
            return false;
        }
        let Some(slot) = &self.contributions.semantics else {
            return false;
        };
        let active_instance = active.instance_id;
        let (disabled, has_activate) = {
            let slot_guard = slot.borrow();
            let Some(collector) = slot_guard.as_ref() else {
                return false;
            };
            if collector.published_instance != Some(active_instance) {
                return false;
            }
            let Some(entry) = collector.published.get(node_id) else {
                return false;
            };
            (entry.disabled, entry.on_activate.is_some())
        };

        match action {
            MobileA11yAction::Focus => {
                self.state.focused_a11y_id = Some(node_id.to_owned());
                cx.notify();
                true
            }
            MobileA11yAction::Activate => {
                let Some(window) = window else {
                    return false;
                };
                if disabled || !has_activate {
                    return false;
                }
                let shell = cx.entity().downgrade();
                let target_id = node_id.to_owned();
                window.defer(cx, move |window, cx| {
                    let cb = shell.upgrade().and_then(|entity| {
                        entity
                            .read(cx)
                            .resolve_live_contributed_activate(active_instance, &target_id)
                    });
                    if let Some(on_activate) = cb {
                        on_activate(window, cx);
                    }
                });
                true
            }
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{
        cell::{Cell, RefCell},
        rc::Rc,
        sync::{Arc, Mutex},
    };

    use affine_client::{AccessibilityRole, AccessibilityState, DirectKind, Origin};
    use ui::{
        Application, Bounds, Context, HeadlessPlatform, IntoElement, Render, Styled, Window,
        WindowBounds, WindowHandle, WindowOptions, div, point, prelude::*, px, size,
    };
    use ui_tokens::{ThemeMode, icons};

    use super::{SemanticNode, SheetSemantics};
    use crate::{
        ContextAction, ContributedPresentation, ContributedSheet, InMemoryPlatformAccessibility,
        Locale, MobileA11yAction, MobileRoute, MobileShellView,
        contributions::{WindowContributions, tests::MobileTestHost},
        seed_showcase_state,
    };

    struct DemoSemanticsView {
        semantics: SheetSemantics,
        stale_semantics: Option<SheetSemantics>,
        render_empty: Rc<Cell<bool>>,
        show_action: Rc<Cell<bool>>,
        action_hits: Rc<Cell<usize>>,
        disabled_hits: Rc<Cell<usize>>,
    }

    impl Render for DemoSemanticsView {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            if self.render_empty.get() {
                return div().w_full().h(px(300.0));
            }
            let action_hits = self.action_hits.clone();
            let disabled_hits = self.disabled_hits.clone();
            let mut root = div()
                .w_full()
                .h(px(300.0))
                .flex()
                .flex_col()
                .child(
                    div()
                        .relative()
                        .w(px(200.0))
                        .h(px(32.0))
                        .snapshot(
                            ui::snap_id!("demo.header"),
                            Some(ui::snap_id!("mobile.shell.root")),
                        )
                        .child(self.semantics.node(
                            "header",
                            SemanticNode {
                                role: AccessibilityRole::Heading,
                                name: "Demo Header".into(),
                                value: None,
                                state: AccessibilityState::default(),
                                on_activate: None,
                            },
                        )),
                )
                .when(self.show_action.get(), |el| {
                    el.child(
                        div()
                            .relative()
                            .w(px(160.0))
                            .h(px(44.0))
                            .snapshot(
                                ui::snap_id!("demo.action"),
                                Some(ui::snap_id!("mobile.shell.root")),
                            )
                            .child(self.semantics.node(
                                "action",
                                SemanticNode {
                                    role: AccessibilityRole::Button,
                                    name: "Run Action".into(),
                                    value: Some("ready".into()),
                                    state: AccessibilityState::default(),
                                    on_activate: Some(Rc::new(move |_, _| {
                                        action_hits.set(action_hits.get() + 1);
                                    })),
                                },
                            )),
                    )
                })
                .child(
                    div()
                        .relative()
                        .w(px(160.0))
                        .h(px(44.0))
                        .child(self.semantics.node(
                            "disabled_btn",
                            SemanticNode {
                                role: AccessibilityRole::Button,
                                name: "Disabled Action".into(),
                                value: None,
                                state: AccessibilityState {
                                    disabled: true,
                                    ..Default::default()
                                },
                                on_activate: Some(Rc::new(move |_, _| {
                                    disabled_hits.set(disabled_hits.get() + 1);
                                })),
                            },
                        )),
                )
                .child(
                    div()
                        .relative()
                        .w(px(160.0))
                        .h(px(44.0))
                        .child(self.semantics.node(
                            "hidden_btn",
                            SemanticNode {
                                role: AccessibilityRole::Button,
                                name: "Hidden Action".into(),
                                value: None,
                                state: AccessibilityState {
                                    hidden: true,
                                    ..Default::default()
                                },
                                on_activate: Some(Rc::new(move |_, _| {})),
                            },
                        )),
                )
                .child(
                    div()
                        .relative()
                        .w(px(120.0))
                        .h(px(40.0))
                        .child(self.semantics.node(
                            "empty_name",
                            SemanticNode {
                                role: AccessibilityRole::Button,
                                name: "".into(),
                                value: None,
                                state: AccessibilityState::default(),
                                on_activate: None,
                            },
                        )),
                )
                .child(
                    div()
                        .w(px(120.0))
                        .h(px(50.0))
                        .overflow_hidden()
                        .child(
                            div()
                                .relative()
                                .mt(px(30.0))
                                .w(px(120.0))
                                .h(px(40.0))
                                .child(self.semantics.node(
                                    "clipped_partial",
                                    SemanticNode {
                                        role: AccessibilityRole::Status,
                                        name: "Partial Status".into(),
                                        value: None,
                                        state: AccessibilityState::default(),
                                        on_activate: None,
                                    },
                                )),
                        )
                        .child(
                            div()
                                .relative()
                                .mt(px(80.0))
                                .w(px(120.0))
                                .h(px(40.0))
                                .child(self.semantics.node(
                                    "clipped_out",
                                    SemanticNode {
                                        role: AccessibilityRole::Button,
                                        name: "Offscreen Button".into(),
                                        value: None,
                                        state: AccessibilityState::default(),
                                        on_activate: None,
                                    },
                                )),
                        ),
                );
            if let Some(stale) = &self.stale_semantics {
                root = root.child(div().relative().w(px(80.0)).h(px(24.0)).child(stale.node(
                    "stale_node",
                    SemanticNode {
                        role: AccessibilityRole::Button,
                        name: "Stale".into(),
                        value: None,
                        state: AccessibilityState::default(),
                        on_activate: None,
                    },
                )));
            }
            root
        }
    }

    #[test]
    fn contributed_sheet_semantics_publishes_clipped_nodes_and_dispatches_actions() {
        let host = MobileTestHost::open(None, None);
        let action_hits = Rc::new(Cell::new(0usize));
        let disabled_hits = Rc::new(Cell::new(0usize));
        let render_empty = Rc::new(Cell::new(false));
        let show_action = Rc::new(Cell::new(true));
        let demo_view_slot: Rc<RefCell<Option<ui::Entity<DemoSemanticsView>>>> = Rc::default();

        let (sheets, doc_id) = host.update(|shell, _, cx| {
            assert!(shell.contributions.semantics.is_none());
            let doc_id = shell.state.active_workspace().docs[0].id.clone();
            shell
                .state
                .open_doc(&doc_id, Origin::Direct(DirectKind::Home));
            let mut slots = WindowContributions::for_test(shell);
            let root_sheets = slots.sheets();
            assert!(root_sheets.semantics().is_none());
            let action_hits_cb = action_hits.clone();
            let disabled_hits_cb = disabled_hits.clone();
            let render_empty_cb = render_empty.clone();
            let show_action_cb = show_action.clone();
            let demo_view_slot_cb = demo_view_slot.clone();
            slots.register_bottom_sheet(ContributedSheet {
                id: "contrib.demo",
                title: "Demo Overlay",
                title_in: None,
                takes_text: false,
                presentation: ContributedPresentation::BottomSheet,
                visible: None,
                build: Rc::new(move |_, handle, cx| {
                    let semantics = handle.semantics().expect("bound handle provides semantics");
                    let render_empty = render_empty_cb.clone();
                    let show_action = show_action_cb.clone();
                    let action_hits = action_hits_cb.clone();
                    let disabled_hits = disabled_hits_cb.clone();
                    let view = cx.new(|_| DemoSemanticsView {
                        semantics,
                        stale_semantics: None,
                        render_empty,
                        show_action,
                        action_hits,
                        disabled_hits,
                    });
                    *demo_view_slot_cb.borrow_mut() = Some(view.clone());
                    view.into()
                }),
            });
            cx.notify();
            (root_sheets, doc_id)
        });
        host.pump();
        assert!(host.update(|shell, _, _| shell.contributions.semantics.is_none()));

        assert!(
            host.app
                .update(|cx| sheets.open_bottom_sheet("contrib.demo", cx))
        );
        host.update(|shell, _, cx| {
            let now = shell.clock_ms(cx);
            shell
                .state
                .sheet_motion
                .settle(now + ui_kit::SWIPE_DIALOG_OPEN_MS + 1.0);
            cx.notify();
        });
        host.pump();

        let snap = host.frame_snapshot();
        let tree = host.update(|shell, _, _| shell.published_a11y_tree().clone());
        assert!(crate::validate_accessibility_tree(&tree).is_empty());
        assert!(!tree.nodes.contains_key("mobile.sheet.contributed_title"));
        assert!(!tree.nodes.contains_key("contrib.demo:empty_name"));
        assert!(!tree.nodes.contains_key("contrib.demo:hidden_btn"));
        assert!(!tree.nodes.contains_key("contrib.demo:clipped_out"));

        let dialog = &tree.nodes["app.sheet.dialog"];
        let published_contrib_ids: Vec<&str> = dialog
            .children
            .iter()
            .map(String::as_str)
            .filter(|id| id.starts_with("contrib.demo:"))
            .collect();
        assert_eq!(
            published_contrib_ids,
            vec![
                "contrib.demo:header",
                "contrib.demo:action",
                "contrib.demo:disabled_btn",
                "contrib.demo:clipped_partial",
            ]
        );
        let action_node = &tree.nodes["contrib.demo:action"];
        assert_eq!(action_node.name, "Run Action");
        assert_eq!(action_node.value.as_deref(), Some("ready"));
        let action_snap_bounds = snap.elements["demo.action"].bounds;
        assert!((action_node.bounds.x - action_snap_bounds.x).abs() < 0.5);
        assert!((action_node.bounds.y - action_snap_bounds.y).abs() < 0.5);
        assert!((action_node.bounds.width - action_snap_bounds.width).abs() < 0.5);
        assert!((action_node.bounds.height - action_snap_bounds.height).abs() < 0.5);
        let partial_node = &tree.nodes["contrib.demo:clipped_partial"];
        assert!((partial_node.bounds.height - 20.0).abs() < 0.5);

        let platform_cases = [
            ("contrib.demo:action", MobileA11yAction::Focus, Some(true)),
            (
                "contrib.demo:action",
                MobileA11yAction::Activate,
                Some(true),
            ),
            (
                "contrib.demo:disabled_btn",
                MobileA11yAction::Activate,
                Some(false),
            ),
            (
                "contrib.demo:hidden_btn",
                MobileA11yAction::Activate,
                Some(false),
            ),
            (
                "contrib.demo:header",
                MobileA11yAction::Activate,
                Some(false),
            ),
            (
                "contrib.demo:missing",
                MobileA11yAction::Activate,
                Some(false),
            ),
        ];
        for (id, action, expected) in platform_cases {
            let got = host.update(|shell, window, cx| {
                shell.perform_platform_a11y_action(id, action, window, cx)
            });
            assert_eq!(
                got, expected,
                "platform action mismatch for {id} {action:?}"
            );
        }
        host.pump();
        assert_eq!(action_hits.get(), 1);
        assert_eq!(disabled_hits.get(), 0);
        let focused_tree = host.update(|shell, _, _| shell.published_a11y_tree().clone());
        assert!(focused_tree.nodes["contrib.demo:action"].focused);
        assert!(!focused_tree.nodes["app.sheet.dialog"].focused);

        let (focus_ok, activate_no_win) = host.update(|shell, _, cx| {
            (
                shell.perform_a11y_action("contrib.demo:header", MobileA11yAction::Focus, cx),
                shell.perform_a11y_action("contrib.demo:action", MobileA11yAction::Activate, cx),
            )
        });
        assert!(focus_ok);
        assert!(!activate_no_win);
        host.pump();
        assert_eq!(action_hits.get(), 1);
        let tree_after_header_focus =
            host.update(|shell, _, _| shell.published_a11y_tree().clone());
        assert!(tree_after_header_focus.nodes["contrib.demo:header"].focused);

        // Removing the focused node through a child-view notify falls back to app.sheet.dialog.
        host.update(|shell, window, cx| {
            assert_eq!(
                shell.perform_platform_a11y_action(
                    "contrib.demo:action",
                    MobileA11yAction::Focus,
                    window,
                    cx,
                ),
                Some(true)
            );
        });
        host.pump();
        show_action.set(false);
        let demo_view = demo_view_slot
            .borrow()
            .clone()
            .expect("demo semantics view");
        host.app.update(|cx| {
            demo_view.update(cx, |_, cx| cx.notify());
        });
        host.pump();
        let fallback_tree = host.update(|shell, _, _| shell.published_a11y_tree().clone());
        assert!(!fallback_tree.nodes.contains_key("contrib.demo:action"));
        assert!(fallback_tree.nodes["app.sheet.dialog"].focused);

        // Rendering a real zero-probe empty frame clears stale nodes and restores fallback title.
        show_action.set(true);
        host.app.update(|cx| {
            demo_view.update(cx, |_, cx| cx.notify());
        });
        host.pump();
        render_empty.set(true);
        host.app.update(|cx| {
            demo_view.update(cx, |_, cx| cx.notify());
        });
        host.pump();
        let empty_frame_tree = host.update(|shell, _, _| shell.published_a11y_tree().clone());
        assert!(crate::validate_accessibility_tree(&empty_frame_tree).is_empty());
        assert_eq!(
            empty_frame_tree.nodes["mobile.sheet.contributed_title"].name,
            "Demo Overlay"
        );
        assert!(
            !empty_frame_tree
                .nodes
                .keys()
                .any(|id| id.starts_with("contrib.demo:"))
        );
        let stale_after_empty = host.update(|shell, window, cx| {
            shell.perform_platform_a11y_action(
                "contrib.demo:action",
                MobileA11yAction::Activate,
                window,
                cx,
            )
        });
        assert_eq!(stale_after_empty, Some(false));

        // Restore nodes, then verify closing drops nodes on frame 1 of the close animation.
        render_empty.set(false);
        host.app.update(|cx| {
            demo_view.update(cx, |_, cx| cx.notify());
        });
        host.pump();
        assert!(host.app.update(|cx| sheets.close_bottom_sheet(cx)));
        let immediate_after_close = host.update(|shell, window, cx| {
            shell.perform_platform_a11y_action(
                "contrib.demo:action",
                MobileA11yAction::Activate,
                window,
                cx,
            )
        });
        assert_eq!(immediate_after_close, Some(false));
        host.pump();
        let closing_tree = host.update(|shell, _, _| shell.published_a11y_tree().clone());
        assert!(crate::validate_accessibility_tree(&closing_tree).is_empty());
        assert!(closing_tree.nodes.contains_key("app.main"));
        assert!(!closing_tree.nodes.contains_key("app.sheet.dialog"));
        assert!(
            !closing_tree
                .nodes
                .keys()
                .any(|id| id.starts_with("contrib.demo:"))
        );
        assert_eq!(action_hits.get(), 1);
        assert_eq!(
            host.update(|shell, _, _| shell.state.route.clone()),
            MobileRoute::Page(doc_id)
        );
    }

    #[test]
    fn contributed_sheet_semantics_guards_same_turn_close_reopen_and_colon_context_action() {
        let host = MobileTestHost::open(None, None);
        let first_hits = Rc::new(Cell::new(0usize));
        let second_hits = Rc::new(Cell::new(0usize));
        let context_hits = Rc::new(Cell::new(0usize));
        let colon_sheet_hits = Rc::new(Cell::new(0usize));
        let build_count = Rc::new(Cell::new(0usize));
        let captured_first_semantics: Rc<RefCell<Option<SheetSemantics>>> = Rc::default();

        let (sheets, doc_id) = host.update(|shell, _, cx| {
            let doc_id = shell.state.active_workspace().docs[0].id.clone();
            shell
                .state
                .open_doc(&doc_id, Origin::Direct(DirectKind::Home));
            let mut slots = WindowContributions::for_test(shell);
            let context_hits_cb = context_hits.clone();
            slots.add_context_action(ContextAction {
                id: "contrib.menu:tools:action",
                label: "Colon Export",
                label_in: None,
                icon: icons::INFORMATION,
                visible: None,
                run: Rc::new(move |_, _| {
                    context_hits_cb.set(context_hits_cb.get() + 1);
                }),
            });
            let colon_sheet_hits_cb = colon_sheet_hits.clone();
            slots.register_bottom_sheet(ContributedSheet {
                id: "contrib.menu:tools",
                title: "Colon Sheet",
                title_in: None,
                takes_text: false,
                presentation: ContributedPresentation::FullScreen,
                visible: None,
                build: Rc::new(move |_, handle, cx| {
                    let semantics = handle.semantics().expect("colon sheet semantics");
                    let hits = colon_sheet_hits_cb.clone();
                    cx.new(|_| DemoSemanticsView {
                        semantics,
                        stale_semantics: None,
                        render_empty: Rc::new(Cell::new(false)),
                        show_action: Rc::new(Cell::new(true)),
                        action_hits: hits,
                        disabled_hits: Rc::new(Cell::new(0usize)),
                    })
                    .into()
                }),
            });
            let captured = captured_first_semantics.clone();
            let first_hits_cb = first_hits.clone();
            let second_hits_cb = second_hits.clone();
            let build_count_cb = build_count.clone();
            slots.register_bottom_sheet(ContributedSheet {
                id: "contrib.dock_sem",
                title: "Passive Dock",
                title_in: None,
                takes_text: false,
                presentation: ContributedPresentation::BottomDock {
                    captures_input: false,
                },
                visible: None,
                build: Rc::new(move |_, handle, cx| {
                    let n = build_count_cb.get() + 1;
                    build_count_cb.set(n);
                    let semantics = handle.semantics().expect("semantics handle");
                    let stale = if n == 1 {
                        *captured.borrow_mut() = Some(semantics.clone());
                        None
                    } else {
                        captured.borrow().clone()
                    };
                    let hits = if n == 1 {
                        first_hits_cb.clone()
                    } else {
                        second_hits_cb.clone()
                    };
                    cx.new(|_| DemoSemanticsView {
                        semantics,
                        stale_semantics: stale,
                        render_empty: Rc::new(Cell::new(false)),
                        show_action: Rc::new(Cell::new(true)),
                        action_hits: hits,
                        disabled_hits: Rc::new(Cell::new(0usize)),
                    })
                    .into()
                }),
            });
            cx.notify();
            (slots.sheets(), doc_id)
        });
        host.pump();

        // Three states for one shared ID ("contrib.menu:tools:action"):
        // 1. While the DocActions menu shows the item, platform dispatch leaves it unclaimed and
        //    non-platform activation runs the ContextAction.
        host.update(|shell, _, cx| {
            let now = shell.clock_ms(cx);
            shell.state.open_sheet(crate::MobileSheet::DocActions, now);
            cx.notify();
        });
        host.pump();
        let platform_unclaimed = host.update(|shell, window, cx| {
            shell.perform_platform_a11y_action(
                "contrib.menu:tools:action",
                MobileA11yAction::Activate,
                window,
                cx,
            )
        });
        assert_eq!(platform_unclaimed, None);
        let context_activated = host.update(|shell, _, cx| {
            shell.perform_a11y_action("contrib.menu:tools:action", MobileA11yAction::Activate, cx)
        });
        assert!(context_activated);
        host.pump();
        assert_eq!(context_hits.get(), 1);

        // 2. While the colon-ID sheet is open, platform dispatch claims and runs the sheet node.
        assert!(
            host.app
                .update(|cx| sheets.open_bottom_sheet("contrib.menu:tools", cx))
        );
        host.pump();
        let colon_tree = host.update(|shell, _, _| shell.published_a11y_tree().clone());
        assert!(colon_tree.nodes.contains_key("contrib.menu:tools:action"));
        let colon_active = host.update(|shell, window, cx| {
            shell.perform_platform_a11y_action(
                "contrib.menu:tools:action",
                MobileA11yAction::Activate,
                window,
                cx,
            )
        });
        assert_eq!(colon_active, Some(true));
        host.pump();
        assert_eq!(colon_sheet_hits.get(), 1);
        assert_eq!(context_hits.get(), 1);

        // 3. After the sheet closes (both before and after the next frame) and the menu is not
        //    shown, the stale ID returns Some(false).
        assert!(host.app.update(|cx| sheets.close_bottom_sheet(cx)));
        let colon_closed_before_pump = host.update(|shell, window, cx| {
            shell.perform_platform_a11y_action(
                "contrib.menu:tools:action",
                MobileA11yAction::Activate,
                window,
                cx,
            )
        });
        assert_eq!(colon_closed_before_pump, Some(false));
        host.pump();
        let colon_closed = host.update(|shell, window, cx| {
            shell.perform_platform_a11y_action(
                "contrib.menu:tools:action",
                MobileA11yAction::Activate,
                window,
                cx,
            )
        });
        assert_eq!(colon_closed, Some(false));
        host.pump();
        assert_eq!(colon_sheet_hits.get(), 1);
        assert_eq!(context_hits.get(), 1);

        // Open passive dock and verify Region + app.main coexist.
        assert!(
            host.app
                .update(|cx| sheets.open_bottom_sheet("contrib.dock_sem", cx))
        );
        host.pump();
        let dock_tree = host.update(|shell, _, _| shell.published_a11y_tree().clone());
        assert!(crate::validate_accessibility_tree(&dock_tree).is_empty());
        assert!(dock_tree.nodes.contains_key("app.main"));
        assert_eq!(
            dock_tree.nodes["app.sheet.dialog"].role,
            AccessibilityRole::Region
        );

        // Same-turn Activate followed by close cancels the deferred callback.
        let closed_same_turn = host.update(|shell, window, cx| {
            let queued = shell.perform_platform_a11y_action(
                "contrib.dock_sem:action",
                MobileA11yAction::Activate,
                window,
                cx,
            );
            let now = shell.clock_ms(cx);
            shell.state.close_contributed_sheet(false, now);
            queued
        });
        assert_eq!(closed_same_turn, Some(true));
        host.pump();
        assert_eq!(first_hits.get(), 0);

        // Reopen (instance 2), then same-turn Activate followed by another reopen (instance 3).
        assert!(
            host.app
                .update(|cx| sheets.open_bottom_sheet("contrib.dock_sem", cx))
        );
        host.pump();
        let reopened_tree = host.update(|shell, _, _| shell.published_a11y_tree().clone());
        assert!(
            !reopened_tree
                .nodes
                .contains_key("contrib.dock_sem:stale_node")
        );
        let swapped_same_turn = host.update(|shell, window, cx| {
            let queued = shell.perform_platform_a11y_action(
                "contrib.dock_sem:action",
                MobileA11yAction::Activate,
                window,
                cx,
            );
            if let Some(active) = shell.contributions.active_sheet.as_mut() {
                active.instance_id += 1;
            }
            queued
        });
        assert_eq!(swapped_same_turn, Some(true));
        host.pump();
        assert_eq!(second_hits.get(), 0);
        assert_eq!(
            host.update(|shell, _, _| shell.state.route.clone()),
            MobileRoute::Page(doc_id)
        );
    }

    #[test]
    fn fullscreen_semantics_publishes_to_sink_and_updates_on_child_notify() {
        let sink = InMemoryPlatformAccessibility::new();
        let sink_arc: Arc<Mutex<dyn affine_client::PlatformAccessibility + Send>> =
            Arc::new(Mutex::new(sink.clone()));
        let platform = HeadlessPlatform::new(390, 844, 2.0);
        let handle_out: Rc<RefCell<Option<WindowHandle<MobileShellView>>>> = Rc::default();
        let handle_slot = handle_out.clone();
        let app = Application::with_platform(platform.clone()).run_embedded(move |cx| {
            crate::register_mobile_fonts(cx).expect("register mobile fonts");
            let state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-09");
            let bounds = Bounds::new(point(px(0.0), px(0.0)), size(px(390.0), px(844.0)));
            let win = cx
                .open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(bounds)),
                        ..WindowOptions::default()
                    },
                    move |_, cx| cx.new(|cx| MobileShellView::with_a11y_sink(state, sink_arc, cx)),
                )
                .expect("open mobile test window");
            *handle_slot.borrow_mut() = Some(win);
        });
        let window = handle_out.borrow_mut().take().expect("window handle");
        let headless = platform.windows().into_iter().next().expect("window");
        let pump = || {
            headless.request_frame();
            platform.run_until_parked();
        };
        pump();

        let show_action = Rc::new(Cell::new(true));
        let view_slot: Rc<RefCell<Option<ui::Entity<DemoSemanticsView>>>> = Rc::default();
        let sheets = app.update(|cx| {
            window
                .update(cx, |shell, _, cx| {
                    let mut slots = WindowContributions::for_test(shell);
                    let show_action_cb = show_action.clone();
                    let view_slot_cb = view_slot.clone();
                    slots.register_bottom_sheet(ContributedSheet {
                        id: "contrib.full_sem",
                        title: "Full Overlay",
                        title_in: None,
                        takes_text: true,
                        presentation: ContributedPresentation::FullScreen,
                        visible: None,
                        build: Rc::new(move |_, handle, cx| {
                            let semantics = handle.semantics().expect("semantics");
                            let show_action = show_action_cb.clone();
                            let view = cx.new(|_| DemoSemanticsView {
                                semantics,
                                stale_semantics: None,
                                render_empty: Rc::new(Cell::new(false)),
                                show_action,
                                action_hits: Rc::new(Cell::new(0usize)),
                                disabled_hits: Rc::new(Cell::new(0usize)),
                            });
                            *view_slot_cb.borrow_mut() = Some(view.clone());
                            view.into()
                        }),
                    });
                    cx.notify();
                    slots.sheets()
                })
                .expect("configure fullscreen sheet")
        });
        pump();

        assert!(app.update(|cx| sheets.open_bottom_sheet("contrib.full_sem", cx)));
        pump();
        let latest = sink.latest_tree().expect("sink published fullscreen tree");
        assert!(crate::validate_accessibility_tree(&latest).is_empty());
        assert!(!latest.nodes.contains_key("app.main"));
        assert!(latest.nodes.contains_key("contrib.full_sem:action"));

        // Notify only the contributed view entity and verify the sink receives the updated tree.
        show_action.set(false);
        let child_view = view_slot.borrow().clone().expect("fullscreen view");
        app.update(|cx| {
            child_view.update(cx, |_, cx| cx.notify());
        });
        pump();
        let updated = sink
            .latest_tree()
            .expect("sink published child-notify update");
        assert!(crate::validate_accessibility_tree(&updated).is_empty());
        assert!(!updated.nodes.contains_key("contrib.full_sem:action"));
        assert!(updated.nodes.contains_key("contrib.full_sem:header"));
    }
}
