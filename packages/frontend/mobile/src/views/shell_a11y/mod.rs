//! Accessibility action dispatch and paint-time tree publication for `MobileShellView`.

mod dispatch;
mod editor;
#[cfg(test)]
mod tests;

use std::{
    cell::RefCell,
    collections::HashMap,
    rc::Rc,
    sync::{Arc, Mutex},
};

use affine_client::{
    AccessibilityBounds, AccessibilityNode, AccessibilityTree, PlatformAccessibility,
};
use ui::{Context, IntoElement, Styled, Window, WindowInsets, canvas, px};

use crate::{
    a11y::{
        InMemoryPlatformAccessibility, SafeAreaMetrics, build_accessibility_tree_with_layout,
        build_frame_accessibility_tree,
    },
    state::{DocMode, MobileAppState, MobileRoute},
};

use super::{A11yBoundsMap, MobileShellView, apply_measured_bounds};

pub(super) fn default_a11y_sink() -> Arc<Mutex<dyn PlatformAccessibility + Send>> {
    Arc::new(Mutex::new(InMemoryPlatformAccessibility::new()))
}

pub(super) fn new_a11y_bounds() -> A11yBoundsMap {
    Rc::new(RefCell::new(HashMap::new()))
}

pub(super) fn initial_a11y_tree(state: &mut MobileAppState) -> AccessibilityTree {
    build_accessibility_tree_with_layout(state, 390.0, 844.0, SafeAreaMetrics::default())
}

fn insert_visible_settings_rows(
    tree: &mut AccessibilityTree,
    rows: Vec<AccessibilityNode>,
    measured: &HashMap<ui::SharedString, AccessibilityBounds>,
    focused_id: Option<&str>,
) {
    let Some(main) = tree.nodes.get_mut("app.main") else {
        return;
    };
    let mut visible = Vec::new();
    for mut node in rows {
        let Some(&bounds) = measured.get(node.id.as_str()) else {
            continue;
        };
        if bounds.width == 0.0 || bounds.height == 0.0 {
            continue;
        }
        node.bounds = bounds;
        node.focused = focused_id == Some(node.id.as_str());
        if node.focused {
            main.focused = false;
        }
        main.children.push(node.id.clone());
        visible.push(node);
    }
    tree.nodes
        .extend(visible.into_iter().map(|node| (node.id.clone(), node)));
}

impl MobileShellView {
    pub fn published_a11y_tree(&self) -> &AccessibilityTree {
        &self.published_a11y_tree
    }

    pub(crate) fn publish_current_a11y_tree(&self) {
        if let Ok(mut sink) = self.a11y_sink.lock() {
            sink.publish_tree(&self.published_a11y_tree);
        }
    }

    pub(crate) fn republish_a11y_tree_with_contributed_semantics(&mut self) {
        self.sync_a11y_tree(
            self.last_viewport.0,
            self.last_viewport.1,
            self.last_safe_area,
        );
        {
            let measured = self.a11y_bounds.borrow();
            apply_measured_bounds(&mut self.published_a11y_tree, &measured);
        }
        self.merge_contributed_semantics();
        self.publish_current_a11y_tree();
    }

    pub(super) fn reset_a11y_bounds(&self) -> A11yBoundsMap {
        self.a11y_bounds.borrow_mut().clear();
        self.reset_contributed_semantics();
        self.a11y_bounds.clone()
    }

    pub(super) fn resolve_frame_metrics(
        &self,
        window: &Window,
    ) -> (f32, f32, WindowInsets, SafeAreaMetrics) {
        let vp = window.viewport_size();
        let viewport_w: f32 = vp.width.into();
        let viewport_h: f32 = vp.height.into();
        let raw_insets = self
            .insets_override
            .clone()
            .unwrap_or_else(|| window.insets());
        let safe_metrics = SafeAreaMetrics {
            left: raw_insets.safe_area.left.into(),
            top: raw_insets.safe_area.top.into(),
            right: raw_insets.safe_area.right.into(),
            bottom: raw_insets.safe_area.bottom.into(),
            keyboard: raw_insets.ime.bottom.into(),
        };
        (viewport_w, viewport_h, raw_insets, safe_metrics)
    }

    /// Build the semantic tree for the current frame. The host `PlatformAccessibility` sink
    /// publishes once at paint time after `apply_measured_bounds` fills layout rects.
    ///
    /// While the embedded editor shows a document with blocks in Page mode, the tree leaves the
    /// blocks to `measure_page_semantics`, which adds only the blocks that the editor paints.
    /// While no editor shows the document, the tree has no block node: the placeholder takes no
    /// input.
    pub(super) fn sync_a11y_tree(
        &mut self,
        viewport_w: f32,
        viewport_h: f32,
        safe_metrics: SafeAreaMetrics,
    ) {
        let defer_page_blocks = match &self.state.route {
            MobileRoute::Page(doc_id) => {
                self.page_editor.entity().is_none()
                    || self.state.page_view_mode(doc_id) == DocMode::Page
                        && self
                            .state
                            .doc_by_id(doc_id)
                            .is_some_and(|doc| !doc.blocks.is_empty())
            }
            _ => false,
        };
        self.published_a11y_tree = build_frame_accessibility_tree(
            &mut self.state,
            viewport_w,
            viewport_h,
            safe_metrics,
            defer_page_blocks,
        );
        self.last_viewport = (viewport_w, viewport_h);
        self.last_safe_area = safe_metrics;
    }

    pub(super) fn a11y_publish_canvas(
        &self,
        sync_bounds: A11yBoundsMap,
        settings_rows: Vec<AccessibilityNode>,
        cx: &Context<Self>,
    ) -> ui::AnyElement {
        let view_entity = cx.entity().clone();
        canvas(
            |_, _, _| (),
            move |_, (), window, cx| {
                let measured = sync_bounds.borrow();
                let _ = view_entity.update(cx, |this, cx| {
                    this.measure_page_semantics(&sync_bounds, window, cx);
                    apply_measured_bounds(&mut this.published_a11y_tree, &measured);
                    this.merge_contributed_semantics();
                    insert_visible_settings_rows(
                        &mut this.published_a11y_tree,
                        settings_rows,
                        &measured,
                        this.state.focused_a11y_id.as_deref(),
                    );
                    this.settings_a11y_scroll_pending = false;
                    this.publish_current_a11y_tree();
                });
            },
        )
        .absolute()
        .w(px(0.0))
        .h(px(0.0))
        .into_any_element()
    }
}
