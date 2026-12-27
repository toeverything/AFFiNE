//! The app tabs of a workspace as a local store keeps them across reloads.

use affine_client::Scope;
use serde::{Deserialize, Serialize};

use crate::{
    DesktopAppState,
    split_view::{DesktopRoute, DocViewMode, SplitLayout},
};

/// The app tabs of a workspace as the store keeps them. Fields that an older store did not
/// write take their defaults.
#[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
pub(in crate::workbench) struct SavedTabs {
    #[serde(default)]
    tabs: Vec<SavedTab>,
    #[serde(default)]
    active_tab: usize,
    #[serde(default)]
    active_pane: usize,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
struct SavedTab {
    #[serde(default)]
    pinned: bool,
    #[serde(default)]
    views: Vec<SavedRoute>,
}

/// A view route. A kind that this version does not know opens All Docs.
#[derive(Debug, PartialEq, Serialize, Deserialize)]
struct SavedRoute {
    kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    id: Option<String>,
    #[serde(default)]
    edgeless: bool,
}

impl SavedRoute {
    fn new(route: &DesktopRoute, mode: DocViewMode) -> Self {
        let (kind, id) = match route {
            DesktopRoute::Doc(id) => ("doc", Some(id)),
            DesktopRoute::AllDocs => ("all", None),
            DesktopRoute::Journals => ("journals", None),
            DesktopRoute::Collection(id) => ("collection", Some(id)),
            DesktopRoute::Tag(id) => ("tag", Some(id)),
            DesktopRoute::Trash => ("trash", None),
            DesktopRoute::Contributed(id) => ("contributed", Some(id)),
        };
        Self {
            kind: kind.to_owned(),
            id: id.cloned(),
            edgeless: mode == DocViewMode::Edgeless,
        }
    }

    /// The route, or `None` for a document that does not open outside Trash.
    fn route(self, openable: &dyn Fn(&str) -> bool) -> Option<(DesktopRoute, DocViewMode)> {
        let mode = if self.edgeless {
            DocViewMode::Edgeless
        } else {
            DocViewMode::Page
        };
        let route = match (self.kind.as_str(), self.id) {
            ("doc", Some(id)) => {
                return openable(&id).then_some((DesktopRoute::Doc(id), mode));
            }
            ("journals", _) => DesktopRoute::Journals,
            ("collection", Some(id)) => DesktopRoute::Collection(id),
            ("tag", Some(id)) => DesktopRoute::Tag(id),
            ("trash", _) => DesktopRoute::Trash,
            ("contributed", Some(id)) if id.starts_with(crate::CONTRIBUTED_ID_PREFIX) => {
                DesktopRoute::Contributed(id)
            }
            _ => DesktopRoute::AllDocs,
        };
        Some((route, DocViewMode::Page))
    }
}

impl SavedTabs {
    /// The tabs of `split` as JSON.
    pub(in crate::workbench) fn json(split: &SplitLayout) -> Option<String> {
        serde_json::to_string(&Self::new(split)).ok()
    }

    fn new(split: &SplitLayout) -> Self {
        let pane = &split.panes[0];
        let tabs =
            pane.tabs
                .iter()
                .map(|tab| SavedTab {
                    pinned: tab.pinned,
                    views: std::iter::once(SavedRoute::new(&tab.route, tab.mode))
                        .chain(
                            split.app_tab_split_panes(tab.id).iter().map(|view| {
                                SavedRoute::new(view.active_route(), view.active_mode())
                            }),
                        )
                        .collect(),
                })
                .collect();
        Self {
            tabs,
            active_tab: pane.active_tab,
            active_pane: split.active_pane,
        }
    }

    /// The layout of these tabs without the views that no longer open. Tabs without a view
    /// close, and the selection falls back to the first tab.
    fn into_layout(self, scope: Scope, openable: &dyn Fn(&str) -> bool) -> Option<SplitLayout> {
        let count = self.tabs.len();
        let tabs: Vec<_> = self
            .tabs
            .into_iter()
            .map(|tab| {
                let views: Vec<_> = tab
                    .views
                    .into_iter()
                    .filter_map(|view| view.route(openable))
                    .collect();
                (tab.pinned, views)
            })
            .filter(|(_, views)| !views.is_empty())
            .collect();
        let (active_tab, active_pane) = if tabs.len() == count {
            (self.active_tab, self.active_pane)
        } else {
            (0, 0)
        };
        SplitLayout::from_tabs(scope, tabs, active_tab, active_pane)
    }
}

impl DesktopAppState {
    /// Open the app tabs that `tabs` gives as JSON for each workspace: the active workspace
    /// shows them and the other workspaces keep them for their next visit.
    pub(crate) fn restore_saved_tabs(&mut self, tabs: impl Fn(&str) -> Option<String>) {
        let store = &self.store;
        let mut layouts = Vec::new();
        for (index, workspace) in store.workspaces.iter().enumerate() {
            let docs = if index == store.active_workspace_idx {
                &store.docs
            } else if let Some(bucket) = store.workspace_buckets.get(&index) {
                &bucket.docs
            } else {
                continue;
            };
            let openable = |id: &str| docs.get(id).is_some_and(|entry| !entry.meta.trashed);
            // The saved format has routes but no account ID. Rebuild both old and new
            // layouts with the canonical local account when reading those routes.
            let scope = Scope::new(
                affine_store::LOCAL_USER_ID,
                "https://app.affine.pro",
                &workspace.id,
            );
            if let Some(layout) = tabs(&workspace.id)
                .and_then(|json| serde_json::from_str::<SavedTabs>(&json).ok())
                .and_then(|saved| saved.into_layout(scope, &openable))
            {
                layouts.push((
                    index == store.active_workspace_idx,
                    workspace.id.clone(),
                    layout,
                ));
            }
        }
        for (active, id, layout) in layouts {
            if active {
                self.split = layout;
            } else {
                self.parked_layouts.insert(id, layout);
            }
        }
    }
}
