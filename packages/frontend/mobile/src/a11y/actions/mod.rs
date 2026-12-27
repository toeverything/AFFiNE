//! `PlatformAccessibility` bridge sink, semantic action dispatcher, and structural validator.

mod dispatch;
mod scroll;
#[cfg(test)]
mod tests;

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

use affine_client::{
    AccessibilityBounds, AccessibilityTree, DirectKind, FolderForestState, NavTarget, Origin,
    PlatformAccessibility,
};
use affine_store::workspace_db::{FavoriteKind, FavoriteRef};
use ui::SharedString;

use crate::state::MobileAppState;

pub(crate) use dispatch::perform_a11y_action_with_layout;

/// Semantic action invoked by a screen reader or platform accessibility bridge.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MobileA11yAction {
    Activate,
    Dismiss,
    Focus,
    ScrollForward,
    ScrollBackward,
}

impl From<affine_client::AccessibilityAction> for MobileA11yAction {
    fn from(value: affine_client::AccessibilityAction) -> Self {
        match value {
            affine_client::AccessibilityAction::Activate => Self::Activate,
            affine_client::AccessibilityAction::Dismiss => Self::Dismiss,
            affine_client::AccessibilityAction::Focus => Self::Focus,
            affine_client::AccessibilityAction::ScrollForward => Self::ScrollForward,
            affine_client::AccessibilityAction::ScrollBackward => Self::ScrollBackward,
        }
    }
}

/// Thread-safe in-memory [`PlatformAccessibility`] sink for hosts and integration tests.
#[derive(Clone, Debug, Default)]
pub struct InMemoryPlatformAccessibility {
    latest: Arc<Mutex<Option<AccessibilityTree>>>,
    publish_count: Arc<Mutex<usize>>,
    announcements: Arc<Mutex<Vec<(String, bool)>>>,
}

impl InMemoryPlatformAccessibility {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn latest_tree(&self) -> Option<AccessibilityTree> {
        self.latest.lock().ok().and_then(|g| g.clone())
    }

    pub fn publish_count(&self) -> usize {
        self.publish_count.lock().map(|g| *g).unwrap_or(0)
    }

    pub fn announcements(&self) -> Vec<(String, bool)> {
        self.announcements
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default()
    }
}

impl PlatformAccessibility for InMemoryPlatformAccessibility {
    fn publish_tree(&mut self, tree: &AccessibilityTree) {
        if let Ok(mut slot) = self.latest.lock() {
            if slot.as_ref() == Some(tree) {
                return;
            }
            *slot = Some(tree.clone());
        }
        if let Ok(mut count) = self.publish_count.lock() {
            *count += 1;
        }
    }

    fn announce(&mut self, message: &str, polite: bool) {
        if let Ok(mut log) = self.announcements.lock() {
            log.push((message.to_string(), polite));
        }
    }
}

/// Overwrite semantic bounds in `tree` with real post-layout painted rectangles.
pub fn apply_measured_bounds(
    tree: &mut AccessibilityTree,
    measured: &HashMap<SharedString, AccessibilityBounds>,
) {
    for (id, node) in &mut tree.nodes {
        if let Some(bounds) = measured.get(id.as_str()) {
            node.bounds = *bounds;
        }
    }
}

/// Parse a workspace-scoped Explorer collection/tag favorite toggle node ID into `(ws_id, target)`.
pub(crate) fn parse_explorer_star_id(node_id: &str) -> Option<(&str, FavoriteRef)> {
    if let Some(rest) = node_id.strip_prefix("mobile.explorer.star.collection.") {
        let (ws_id, id) = crate::decode_scoped_doc_target(rest)?;
        return (!ws_id.is_empty() && !id.is_empty())
            .then(|| (ws_id, FavoriteRef::new(FavoriteKind::Collection, id)));
    }
    let rest = node_id.strip_prefix("mobile.explorer.star.tag.")?;
    let (ws_id, id) = crate::decode_scoped_doc_target(rest)?;
    (!ws_id.is_empty() && !id.is_empty()).then(|| (ws_id, FavoriteRef::new(FavoriteKind::Tag, id)))
}

/// Derive the navigation [`Origin`] for opening `doc_id` from the current Explorer context.
///
/// Shared by both visual Explorer row clicks and semantic `perform_a11y_action` activations so
/// folder placements, collections, tags, and All Docs / Trash produce identical breadcrumbs.
pub fn derive_explorer_doc_origin(state: &mut MobileAppState, doc_id: &str) -> Origin {
    let target = state
        .active_workspace()
        .history
        .current()
        .map(|e| e.target.clone())
        .unwrap_or(NavTarget::AllDocs);
    match target {
        NavTarget::Folder(folder_id) => {
            if let FolderForestState::Ready(forest) = state.forest_state()
                && let Some(placement) = forest
                    .doc_links_in_folder(&folder_id)
                    .into_iter()
                    .find(|p| p.doc_id == doc_id)
            {
                return Origin::Placement {
                    link_id: placement.link_id.clone(),
                };
            }
            Origin::Direct(DirectKind::AllDocs)
        }
        NavTarget::Collection(col_id) if !col_id.is_empty() => Origin::Collection(col_id),
        NavTarget::Tag(tag_id) if !tag_id.is_empty() => Origin::Tag(tag_id),
        _ => Origin::Direct(DirectKind::AllDocs),
    }
}

/// Dispatch a semantic accessibility action against `node_id` on `state` using the default
/// `390x844` mobile viewport and zero safe-area insets.
///
/// While any modal sheet is open (`state.active_sheet != MobileSheet::None`), background nodes
/// outside the active sheet are rejected so screen-reader actions cannot leak behind a modal.
pub fn perform_a11y_action(
    state: &mut MobileAppState,
    node_id: &str,
    action: MobileA11yAction,
    now_ms: f64,
) -> bool {
    perform_a11y_action_with_viewport(
        state,
        node_id,
        action,
        now_ms,
        390.0,
        844.0,
        super::SafeAreaMetrics::default(),
    )
}

/// Dispatch a semantic accessibility action against `node_id` on `state` using the given
/// viewport dimensions and four-edge safe-area insets.
pub fn perform_a11y_action_with_viewport(
    state: &mut MobileAppState,
    node_id: &str,
    action: MobileA11yAction,
    now_ms: f64,
    viewport_width: f32,
    viewport_height: f32,
    safe_area: super::SafeAreaMetrics,
) -> bool {
    perform_a11y_action_with_layout(
        state,
        node_id,
        action,
        now_ms,
        viewport_width,
        viewport_height,
        safe_area,
    )
}
