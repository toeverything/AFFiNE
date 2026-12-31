//! Multi-tab workbench panes, side-by-side Split View, and per-pane independent
//! navigation history (`Alt/Cmd+[` and `Alt/Cmd+]`) backed by `affine_client::NavHistory`.

use std::collections::BTreeMap;

use affine_client::{NavEntry, Scope};

mod indicator;
mod pane;

pub(crate) use indicator::SplitIndicator;

pub use pane::{DesktopRoute, DocViewMode, PaneId, PaneState, TabItem};

/// Physical `(left, width)` of split pane `idx` in viewport coordinates.
///
/// In LTR the sidebar sits on the left and panes flow left-to-right; in RTL the sidebar sits on
/// the right, the inspector sits on the left, and panes flow right-to-left from `vp_w - sidebar_w`.
pub(crate) fn pane_horizontal_span(
    vp_w: f32,
    sidebar_w: f32,
    workbench_w: f32,
    fractions: &[f32],
    idx: usize,
    folded: bool,
    direction: ui::Direction,
) -> (f32, f32) {
    if folded {
        let left = if direction.is_rtl() {
            (vp_w - sidebar_w - workbench_w).max(0.0)
        } else {
            sidebar_w
        };
        return (left, workbench_w);
    }
    let start = fractions.get(..idx).into_iter().flatten().sum::<f32>() * workbench_w;
    let pane_w = fractions.get(idx).copied().unwrap_or(1.0) * workbench_w;
    let left = if direction.is_rtl() {
        (vp_w - sidebar_w - start - pane_w).max(0.0)
    } else {
        sidebar_w + start
    };
    (left, pane_w)
}

/// The side of a pane where a drop opens a new split view.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum SplitEdge {
    Left,
    Right,
}

const MAX_CLOSED_TABS: usize = 16;

#[derive(Clone, Debug)]
struct ClosedTab {
    views: Vec<(DesktopRoute, DocViewMode)>,
    split_ratio: f32,
    dividers: [f32; 2],
}

/// Workbench split layout managing 1..=3 horizontal panes.
pub struct SplitLayout {
    pub panes: Vec<PaneState>,
    pub active_pane: usize,
    /// Relative width ratio of the first pane in 2-pane horizontal split (`0.25..=0.75`).
    pub split_ratio: f32,
    /// The shell has read the local tab layouts before applying any startup route.
    pub(crate) local_tabs_loaded: bool,
    next_pane_id: PaneId,
    three_pane_dividers: [f32; 2],
    app_tab_owner: u64,
    app_tab_splits: BTreeMap<u64, AppTabSplit>,
    closed_tabs: Vec<ClosedTab>,
}

struct AppTabSplit {
    panes: Vec<PaneState>,
    active: usize,
    split_ratio: f32,
    dividers: [f32; 2],
}

impl AppTabSplit {
    fn new(panes: Vec<PaneState>, split_ratio: f32, dividers: [f32; 2]) -> Self {
        Self {
            panes,
            active: 0,
            split_ratio,
            dividers,
        }
    }
}

impl SplitLayout {
    pub const MIN_RATIO: f32 = 0.25;
    pub const MAX_RATIO: f32 = 0.75;
    pub const MAX_PANES: usize = 3;

    pub fn single(scope: Scope, initial_route: DesktopRoute, mode: DocViewMode) -> Self {
        Self {
            panes: vec![PaneState::new(1, scope, initial_route, mode)],
            active_pane: 0,
            split_ratio: 0.5,
            local_tabs_loaded: false,
            next_pane_id: 2,
            three_pane_dividers: [1.0 / 3.0, 2.0 / 3.0],
            app_tab_owner: 1,
            app_tab_splits: BTreeMap::new(),
            closed_tabs: Vec::new(),
        }
    }

    /// A layout of app tabs, each with its pin state and its views. Pinned tabs come first.
    /// Returns `None` without a tab or for a tab without a view.
    pub(crate) fn from_tabs(
        scope: Scope,
        tabs: Vec<(bool, Vec<(DesktopRoute, DocViewMode)>)>,
        active_tab: usize,
        active_pane: usize,
    ) -> Option<Self> {
        let (pinned, unpinned): (Vec<_>, Vec<_>) = tabs.into_iter().partition(|tab| tab.0);
        let mut tabs = pinned.into_iter().chain(unpinned);
        let (pinned, mut views) = tabs.next()?;
        let (route, mode) = views.first().cloned()?;
        views.remove(0);
        let mut layout = Self::single(scope.clone(), route, mode);
        layout.panes[0].tabs[0].pinned = pinned;
        let mut splits = vec![(layout.panes[0].tabs[0].id, views)];
        for (pinned, mut views) in tabs {
            let (route, mode) = views.first().cloned()?;
            views.remove(0);
            let id = layout.panes[0].add_tab(scope.clone(), route, mode, pinned, false);
            splits.push((id, views));
        }
        for (id, views) in splits {
            let panes: Vec<_> = views
                .into_iter()
                .take(Self::MAX_PANES - 1)
                .map(|(route, mode)| layout.new_pane(scope.clone(), route, mode))
                .collect();
            if !panes.is_empty() {
                layout
                    .app_tab_splits
                    .insert(id, AppTabSplit::new(panes, 0.5, [1.0 / 3.0, 2.0 / 3.0]));
            }
        }
        let owner = layout.panes[0].tabs[0].id;
        if let Some(split) = layout.app_tab_splits.remove(&owner) {
            layout.panes.extend(split.panes);
        }
        let last = layout.panes[0].tabs.len() - 1;
        layout.panes[0].select_tab(active_tab.min(last));
        layout.sync_app_tab();
        layout.focus_pane(active_pane);
        Some(layout)
    }

    pub fn is_split(&self) -> bool {
        self.panes.len() > 1
    }

    pub fn active(&self) -> &PaneState {
        &self.panes[self.active_pane]
    }

    pub fn active_mut(&mut self) -> &mut PaneState {
        &mut self.panes[self.active_pane]
    }

    pub fn focus_pane(&mut self, idx: usize) {
        if idx < self.panes.len() && idx != self.active_pane {
            self.active_pane = idx;
            self.panes[idx].history.touch_current_visit();
        }
    }

    pub(crate) fn history_entries(&self) -> impl Iterator<Item = &NavEntry> {
        self.panes
            .iter()
            .chain(self.app_tab_splits.values().flat_map(|split| &split.panes))
            .flat_map(PaneState::history_entries)
    }

    pub(crate) fn retain_doc_routes(&mut self, scope: &Scope, openable: impl Fn(&str) -> bool) {
        for pane in self.panes.iter_mut().chain(
            self.app_tab_splits
                .values_mut()
                .flat_map(|split| &mut split.panes),
        ) {
            pane.retain_doc_routes(scope, &openable);
        }
    }

    pub(crate) fn has_contributed_routes(&self) -> bool {
        self.panes
            .iter()
            .chain(
                self.app_tab_splits
                    .values()
                    .flat_map(|split| split.panes.iter()),
            )
            .any(PaneState::has_contributed_routes)
    }

    pub(crate) fn retain_contributed_routes(
        &mut self,
        scope: &Scope,
        valid: impl Fn(&str) -> bool,
    ) {
        for pane in self.panes.iter_mut().chain(
            self.app_tab_splits
                .values_mut()
                .flat_map(|split| &mut split.panes),
        ) {
            pane.retain_contributed_routes(scope, &valid);
        }
    }

    pub fn set_split_ratio(&mut self, ratio: f32) {
        self.split_ratio = ratio.clamp(Self::MIN_RATIO, Self::MAX_RATIO);
    }

    pub(crate) fn sync_app_tab(&mut self) {
        let active_tab_id = self.panes[0].active_tab().id;
        if active_tab_id != self.app_tab_owner {
            let previous = self.app_tab_owner;
            let panes = self.panes.split_off(1);
            if !panes.is_empty() && self.panes[0].tabs.iter().any(|tab| tab.id == previous) {
                self.app_tab_splits.insert(
                    previous,
                    AppTabSplit {
                        panes,
                        active: self.active_pane,
                        split_ratio: self.split_ratio,
                        dividers: self.three_pane_dividers,
                    },
                );
            }
            if let Some(tab) = self.app_tab_splits.remove(&active_tab_id) {
                self.panes.extend(tab.panes);
                self.active_pane = tab.active;
                self.split_ratio = tab.split_ratio;
                self.three_pane_dividers = tab.dividers;
            } else {
                (self.active_pane, self.split_ratio, self.three_pane_dividers) =
                    (0, 0.5, [1.0 / 3.0, 2.0 / 3.0]);
            }
            self.app_tab_owner = active_tab_id;
        }
        self.app_tab_splits
            .retain(|id, _| self.panes[0].tabs.iter().any(|tab| tab.id == *id));
    }

    pub(crate) fn app_tab_split_panes(&self, tab_id: u64) -> &[PaneState] {
        if tab_id == self.app_tab_owner {
            &self.panes[1..]
        } else {
            self.app_tab_splits
                .get(&tab_id)
                .map_or(&[], |tab| tab.panes.as_slice())
        }
    }

    /// Show view `view` of app tab `tab_id`: select the tab and focus that pane.
    pub(crate) fn activate_app_tab_view(&mut self, tab_id: u64, view: usize) -> bool {
        let Some(index) = self.panes[0].tab_index(tab_id) else {
            return false;
        };
        self.panes[0].select_tab(index);
        self.sync_app_tab();
        self.focus_pane(view);
        true
    }

    fn push_closed_tab(&mut self, tab: ClosedTab) {
        if self.closed_tabs.len() >= MAX_CLOSED_TABS {
            self.closed_tabs.remove(0);
        }
        self.closed_tabs.push(tab);
    }

    pub(crate) fn close_app_tab(&mut self, tab_id: u64) -> bool {
        let Some(index) = self.panes[0].tab_index(tab_id) else {
            return false;
        };
        let mut views = vec![(
            self.panes[0].tabs[index].route.clone(),
            self.panes[0].tabs[index].mode,
        )];
        views.extend(
            self.app_tab_split_panes(tab_id)
                .iter()
                .map(|pane| (pane.active_route().clone(), pane.active_mode())),
        );
        let (split_ratio, dividers) = if tab_id == self.app_tab_owner {
            (self.split_ratio, self.three_pane_dividers)
        } else if let Some(split) = self.app_tab_splits.get(&tab_id) {
            (split.split_ratio, split.dividers)
        } else {
            (0.5, [1.0 / 3.0, 2.0 / 3.0])
        };
        let closed = self.panes[0].close_tab(index);
        self.sync_app_tab();
        if closed {
            self.push_closed_tab(ClosedTab {
                views,
                split_ratio,
                dividers,
            });
        }
        closed
    }

    /// Close the active split view, or the active unpinned app tab (falling back to `AllDocs`
    /// when a single unpinned tab remains). Pinned tabs are never closed by `Cmd/Ctrl+W`.
    pub(crate) fn close_active_view_or_tab(&mut self, scope: Scope) -> bool {
        if self.is_split() {
            return self.close_pane(self.active_pane);
        }
        let active = self.panes[0].active_tab();
        if active.pinned {
            return false;
        }
        if self.panes[0].tabs.len() > 1 {
            let id = active.id;
            return self.close_app_tab(id);
        }
        if let Some((route, mode)) = self.panes[0].reset_active_tab_to_all_docs(scope) {
            self.push_closed_tab(ClosedTab {
                views: vec![(route, mode)],
                split_ratio: 0.5,
                dividers: [1.0 / 3.0, 2.0 / 3.0],
            });
            self.sync_app_tab();
            return true;
        }
        false
    }

    /// Reopen the most recently closed app tab whose views are still openable.
    pub(crate) fn reopen_closed_tab(
        &mut self,
        scope: Scope,
        openable: impl Fn(&str) -> bool,
    ) -> bool {
        while let Some(closed) = self.closed_tabs.pop() {
            let mut views: Vec<_> = closed
                .views
                .into_iter()
                .filter(|(route, _)| route.doc_id().is_none_or(&openable))
                .collect();
            if views.is_empty() {
                continue;
            }
            let (first_route, first_mode) = views.remove(0);
            self.panes[0].push_tab(scope.clone(), first_route, first_mode);
            self.sync_app_tab();
            if !views.is_empty() {
                for (route, mode) in views.into_iter().take(Self::MAX_PANES - 1) {
                    self.open_in_split(scope.clone(), route, mode);
                }
                self.split_ratio = closed.split_ratio;
                self.three_pane_dividers = closed.dividers;
                self.focus_pane(0);
            }
            return true;
        }
        false
    }

    pub(crate) fn cycle_app_tab(&mut self, forward: bool) -> bool {
        if self.panes[0].select_prev_or_next_tab(forward) {
            self.sync_app_tab();
            true
        } else {
            false
        }
    }

    pub(crate) fn select_app_tab_shortcut(&mut self, number: usize) -> bool {
        if self.panes[0].select_tab_by_number(number) {
            self.sync_app_tab();
            true
        } else {
            false
        }
    }

    pub(crate) fn can_apply_app_tab_action(
        &self,
        action: u8,
        openable: impl Fn(&str) -> bool,
    ) -> bool {
        match action {
            0 | 1 => true,
            2 => {
                self.is_split() || {
                    let active = self.panes[0].active_tab();
                    !active.pinned
                        && (self.panes[0].tabs.len() > 1 || active.route != DesktopRoute::AllDocs)
                }
            }
            3 => self.closed_tabs.iter().rev().any(|closed| {
                closed
                    .views
                    .iter()
                    .any(|(route, _)| route.doc_id().is_none_or(&openable))
            }),
            4 | 5 => self.panes[0].tabs.len() > 1,
            n => self.panes[0].can_select_tab_by_number(usize::from(n.saturating_sub(10))),
        }
    }

    pub(crate) fn active_doc_link(
        &self,
        workspace_id: &str,
        origin: &str,
        web: bool,
    ) -> Option<String> {
        let pane = self.active();
        let doc_id = pane.active_route().doc_id()?;
        let mode = (pane.active_mode() == DocViewMode::Edgeless).then_some("edgeless");
        Some(playground::BlockLink::document_url(
            origin,
            workspace_id,
            doc_id,
            mode,
            &[] as &[&str],
            &[] as &[&str],
            web,
        ))
    }

    /// Close the unpinned app tabs other than `tab_id` and select it.
    pub(crate) fn close_other_app_tabs(&mut self, tab_id: u64) {
        if let Some(index) = self.panes[0].tab_index(tab_id) {
            self.panes[0].close_other_tabs(index);
            self.sync_app_tab();
        }
    }

    pub(crate) fn set_app_tab_pinned(&mut self, tab_id: u64, pinned: bool) {
        if let Some(index) = self.panes[0].tab_index(tab_id) {
            self.panes[0].set_tab_pinned(index, pinned);
        }
    }

    fn new_pane(&mut self, scope: Scope, route: DesktopRoute, mode: DocViewMode) -> PaneState {
        let id = self.next_pane_id;
        self.next_pane_id += 1;
        PaneState::new(id, scope, route, mode)
    }

    /// Open All Docs beside the single view of app tab `tab_id` and keep the focus where it is.
    pub(crate) fn open_all_docs_beside_app_tab(&mut self, scope: Scope, tab_id: u64) -> bool {
        if self.panes[0].tab_index(tab_id).is_none() || !self.app_tab_split_panes(tab_id).is_empty()
        {
            return false;
        }
        let pane = self.new_pane(scope, DesktopRoute::AllDocs, DocViewMode::Page);
        if tab_id == self.app_tab_owner {
            self.panes.push(pane);
        } else {
            let split = AppTabSplit::new(vec![pane], 0.5, [1.0 / 3.0, 2.0 / 3.0]);
            self.app_tab_splits.insert(tab_id, split);
        }
        true
    }

    /// Move view `view` of app tab `tab_id` to a new tab with the same pin state, and select it.
    pub(crate) fn separate_app_tab_view(&mut self, scope: Scope, tab_id: u64, view: usize) -> bool {
        let Some(index) = self.panes[0].tab_index(tab_id) else {
            return false;
        };
        let pinned = self.panes[0].tabs[index].pinned;
        self.panes[0].select_tab(index);
        self.sync_app_tab();
        let Some(pane) = self.panes.get(view).filter(|_| self.is_split()) else {
            return false;
        };
        let (route, mode) = (pane.active_route().clone(), pane.active_mode());
        self.close_pane(view);
        self.panes[0].add_tab(scope, route, mode, pinned, true);
        self.sync_app_tab();
        true
    }

    /// Add an unpinned copy of app tab `tab_id` and its views at the end, without selecting it.
    pub(crate) fn duplicate_app_tab(&mut self, scope: Scope, tab_id: u64) -> bool {
        let Some(tab) = self.panes[0]
            .tab_index(tab_id)
            .map(|index| self.panes[0].tabs[index].clone())
        else {
            return false;
        };
        let views: Vec<_> = self
            .app_tab_split_panes(tab_id)
            .iter()
            .map(|pane| (pane.active_route().clone(), pane.active_mode()))
            .collect();
        let (split_ratio, dividers) = match self.app_tab_splits.get(&tab_id) {
            Some(split) => (split.split_ratio, split.dividers),
            None => (self.split_ratio, self.three_pane_dividers),
        };
        let id = self.panes[0].add_tab(scope.clone(), tab.route, tab.mode, false, false);
        if !views.is_empty() {
            let panes = views
                .into_iter()
                .map(|(route, mode)| self.new_pane(scope.clone(), route, mode))
                .collect();
            let split = AppTabSplit::new(panes, split_ratio, dividers);
            self.app_tab_splits.insert(id, split);
        }
        true
    }

    pub(crate) fn mounted_panes(&self) -> impl Iterator<Item = &PaneState> {
        self.panes
            .iter()
            .chain(self.app_tab_splits.values().flat_map(|tab| &tab.panes))
    }

    pub(crate) fn mounted_pane_ids(&self) -> Vec<PaneId> {
        self.mounted_panes().map(|pane| pane.id).collect()
    }

    pub(crate) fn pane_fractions(&self) -> [f32; 3] {
        match self.panes.len() {
            1 => [1.0, 0.0, 0.0],
            2 => [self.split_ratio, 1.0 - self.split_ratio, 0.0],
            _ => {
                let [first, second] = self.three_pane_dividers;
                [first, second - first, 1.0 - second]
            }
        }
    }

    pub(crate) fn move_three_pane_divider(&mut self, divider: usize, ratio: f32) {
        let [first, second] = self.three_pane_dividers;
        let minimum = Self::MIN_RATIO;
        self.three_pane_dividers[divider] = if divider == 0 {
            ratio.clamp(minimum, second - minimum)
        } else {
            ratio.clamp(first + minimum, 1.0 - minimum)
        };
    }

    /// Open `route` in a side-by-side split pane (creating one if currently single-pane,
    /// or reusing the rightmost split pane when already at `MAX_PANES`).
    pub fn open_in_split(&mut self, scope: Scope, route: DesktopRoute, mode: DocViewMode) -> usize {
        if self.panes.len() < Self::MAX_PANES {
            let pane = self.new_pane(scope, route, mode);
            self.panes.push(pane);
            self.active_pane = self.panes.len() - 1;
        } else {
            let last = self.panes.len() - 1;
            self.panes[last].navigate(scope, route, Some(mode));
            self.active_pane = last;
        }
        self.active_pane
    }

    /// Open `route` in a new split view at the `edge` side of pane `target` and focus it.
    /// Returns the index of the new pane, or `None` when the layout has `MAX_PANES` panes
    /// or no pane `target`.
    pub fn open_in_split_at(
        &mut self,
        scope: Scope,
        target: PaneId,
        edge: SplitEdge,
        route: DesktopRoute,
        mode: DocViewMode,
    ) -> Option<usize> {
        let at = self.split_insert_index(target, edge)?;
        let mut pane = self.new_pane(scope, route, mode);
        if at == 0 {
            // The first pane holds the app tabs.
            self.panes[0].swap_tab_strip(&mut pane);
        }
        self.panes.insert(at, pane);
        self.active_pane = at;
        Some(at)
    }

    /// The index that [`Self::open_in_split_at`] gives the new pane.
    pub(crate) fn split_insert_index(&self, target: PaneId, edge: SplitEdge) -> Option<usize> {
        if self.panes.len() >= Self::MAX_PANES {
            return None;
        }
        let index = self.panes.iter().position(|pane| pane.id == target)?;
        Some(index + usize::from(edge == SplitEdge::Right))
    }

    pub(crate) fn replace_active_split(
        &mut self,
        scope: Scope,
        route: DesktopRoute,
        mode: DocViewMode,
    ) {
        self.panes.truncate(1);
        (self.active_pane, self.split_ratio, self.three_pane_dividers) =
            (0, 0.5, [1.0 / 3.0, 2.0 / 3.0]);
        self.panes[0].navigate(scope.clone(), route.clone(), Some(mode));
        self.open_in_split(scope, route, mode.toggle());
    }

    /// Split the currently active document side-by-side in the opposite mode (`Page` <-> `Edgeless`).
    pub fn split_active_doc_opposite_mode(&mut self, scope: Scope) -> bool {
        let (route, opposite) = (
            self.active().active_route().clone(),
            self.active().active_mode().toggle(),
        );
        self.open_in_split(scope, route, opposite);
        true
    }

    fn move_pane(&mut self, from: usize, to: usize) {
        if from == to || from >= self.panes.len() || to >= self.panes.len() {
            return;
        }
        let active = self.active().id;
        let mut widths = self.pane_fractions();
        if from < to {
            widths[from..=to].rotate_left(1);
        } else {
            widths[to..=from].rotate_right(1);
        }
        if from == 0 || to == 0 {
            let new_first = if from == 0 { 1 } else { from };
            let (first, rest) = self.panes.split_at_mut(1);
            first[0].swap_tab_strip(&mut rest[new_first - 1]);
        }
        let pane = self.panes.remove(from);
        self.panes.insert(to, pane);
        if self.panes.len() == 2 {
            self.set_split_ratio(widths[0]);
        } else {
            self.three_pane_dividers = [widths[0], widths[0] + widths[1]];
        }
        if let Some(index) = self.panes.iter().position(|pane| pane.id == active) {
            self.active_pane = index;
        }
    }

    /// Close pane at `idx`; never closes the final remaining pane.
    pub fn close_pane(&mut self, idx: usize) -> bool {
        if self.panes.len() <= 1 || idx >= self.panes.len() {
            return false;
        }
        let widths = self.pane_fractions();
        let closed = self.panes.remove(idx);
        if idx == 0 {
            self.panes[0].take_tabs_from(closed);
        }
        if idx < self.active_pane || self.active_pane == self.panes.len() {
            self.active_pane -= 1;
        }
        if self.panes.len() == 2 {
            let first = widths[usize::from(idx == 0)];
            self.set_split_ratio(first / (1.0 - widths[idx]));
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use affine_client::NavTarget;

    use super::*;

    fn test_scope() -> Scope {
        Scope::new("u-1", "https://app.affine.pro", "ws-1")
    }

    #[test]
    fn app_tabs_keep_independent_history_and_split_panes() {
        let mut layout =
            SplitLayout::single(test_scope(), DesktopRoute::AllDocs, DocViewMode::Page);
        layout
            .active_mut()
            .navigate(test_scope(), DesktopRoute::Journals, None);
        layout.open_in_split(
            test_scope(),
            DesktopRoute::Collection("c".into()),
            DocViewMode::Page,
        );
        let right = layout.active().id;

        layout.panes[0].push_tab(test_scope(), DesktopRoute::Trash, DocViewMode::Page);
        layout.sync_app_tab();
        assert_eq!(layout.panes.len(), 1);
        assert!(!layout.active().can_go_back());

        layout.panes[0].select_tab(0);
        layout.sync_app_tab();
        assert_eq!(layout.active().id, right);
        assert!(layout.panes[0].go_back());
        assert_eq!(layout.panes[0].active_route(), &DesktopRoute::AllDocs);
        assert!(layout.close_pane(0));
        assert_eq!(layout.active().tabs.len(), 2);
        assert_eq!(
            layout.active().active_route(),
            &DesktopRoute::Collection("c".into())
        );
    }

    #[test]
    fn nav_targets_without_a_workbench_page_fall_back_to_all_docs() {
        for target in [
            NavTarget::Home,
            NavTarget::Search,
            NavTarget::Settings,
            NavTarget::Folder("folder".into()),
        ] {
            assert_eq!(
                DesktopRoute::from_nav_target(&target),
                DesktopRoute::AllDocs
            );
        }
    }

    fn tab_routes(layout: &SplitLayout) -> Vec<(DesktopRoute, bool)> {
        let pane = &layout.panes[0];
        pane.tabs
            .iter()
            .map(|tab| (tab.route.clone(), tab.pinned))
            .collect()
    }

    #[test]
    fn app_tab_pin_close_duplicate_split_and_separate_follow_the_tab_menu() {
        let doc = |id: &str| DesktopRoute::Doc(id.into());
        let mut layout = SplitLayout::single(test_scope(), doc("a"), DocViewMode::Page);
        for id in ["b", "c"] {
            layout.panes[0].push_tab(test_scope(), doc(id), DocViewMode::Page);
        }
        layout.sync_app_tab();
        let ids: Vec<_> = layout.panes[0].tabs.iter().map(|tab| tab.id).collect();

        // Pinning moves the tab to the end of the pinned tabs and keeps the selection.
        layout.set_app_tab_pinned(ids[2], true);
        layout.set_app_tab_pinned(ids[1], true);
        assert_eq!(
            tab_routes(&layout),
            [(doc("c"), true), (doc("b"), true), (doc("a"), false)]
        );
        assert_eq!(layout.panes[0].active_route(), &doc("c"));
        layout.set_app_tab_pinned(ids[2], false);
        assert_eq!(
            tab_routes(&layout),
            [(doc("b"), true), (doc("c"), false), (doc("a"), false)]
        );

        // Open in split view adds All Docs beside an inactive tab without selecting it.
        assert!(layout.open_all_docs_beside_app_tab(test_scope(), ids[0]));
        assert!(!layout.open_all_docs_beside_app_tab(test_scope(), ids[0]));
        assert!(!layout.is_split());
        assert_eq!(layout.app_tab_split_panes(ids[0]).len(), 1);

        // Duplicate copies the views to a new unpinned tab at the end.
        assert!(layout.duplicate_app_tab(test_scope(), ids[0]));
        let copy = layout.panes[0].tabs[3].id;
        assert_eq!(layout.panes[0].tabs[3].route, doc("a"));
        assert_eq!(
            layout.app_tab_split_panes(copy)[0].active_route(),
            &DesktopRoute::AllDocs
        );
        assert_eq!(layout.panes[0].active_route(), &doc("c"));

        // A click on the second view selects the tab and focuses that pane.
        assert!(layout.activate_app_tab_view(ids[0], 1));
        assert_eq!(layout.active_pane, 1);
        assert_eq!(layout.panes[0].active_route(), &doc("a"));

        // Separate moves the first view to a new selected tab and keeps the other view.
        assert!(layout.separate_app_tab_view(test_scope(), ids[0], 0));
        assert_eq!(layout.panes[0].active_route(), &doc("a"));
        assert!(!layout.is_split());
        let source = layout.panes[0].tabs[2].id;
        assert_eq!(source, ids[0]);
        assert_eq!(layout.panes[0].tabs[2].route, DesktopRoute::AllDocs);
        assert!(layout.app_tab_split_panes(source).is_empty());
        assert!(!layout.separate_app_tab_view(test_scope(), source, 1));

        // Close other tabs keeps the pinned tabs and selects the target.
        layout.close_other_app_tabs(copy);
        assert_eq!(tab_routes(&layout), [(doc("b"), true), (doc("a"), false)]);
        assert_eq!(layout.panes[0].active_route(), &doc("a"));
        assert!(layout.is_split());
        assert!(layout.close_app_tab(ids[1]));
        assert!(!layout.close_app_tab(copy));
        assert_eq!(tab_routes(&layout), [(doc("a"), false)]);
    }

    #[test]
    fn three_pane_dividers_move_only_the_adjacent_panes_and_keep_focus_on_close() {
        let mut layout =
            SplitLayout::single(test_scope(), DesktopRoute::AllDocs, DocViewMode::Page);
        layout.open_in_split(test_scope(), DesktopRoute::Journals, DocViewMode::Page);
        layout.open_in_split(
            test_scope(),
            DesktopRoute::Collection("c".into()),
            DocViewMode::Page,
        );
        let [first, _, third] = layout.pane_fractions();
        layout.move_three_pane_divider(0, 0.35);
        let [new_first, _, new_third] = layout.pane_fractions();
        assert_eq!(new_first, 0.35);
        assert_eq!(new_third, third);
        layout.move_three_pane_divider(1, 0.73);
        let [still_first, second, new_third] = layout.pane_fractions();
        assert_ne!(still_first, first);
        assert_eq!(still_first, new_first);
        assert!((second - 0.38).abs() < 1e-6);
        assert!((new_third - 0.27).abs() < 1e-6);

        layout.focus_pane(1);
        let focused = layout.active().id;
        assert!(layout.close_pane(0));
        assert_eq!(layout.active().id, focused);
    }

    #[test]
    fn pane_history_restores_doc_view_mode_on_back_and_forward() {
        let scope = test_scope();
        let doc_a = DesktopRoute::Doc("doc-a".into());
        let doc_b = DesktopRoute::Doc("doc-b".into());
        let mut pane = PaneState::new(1, scope.clone(), doc_a.clone(), DocViewMode::Page);
        let tab_id = pane.active_tab().id;

        pane.navigate(scope, doc_b.clone(), Some(DocViewMode::Edgeless));
        assert_eq!(pane.active_tab().id, tab_id);
        assert_eq!(pane.active_route(), &doc_b);
        assert_eq!(pane.active_mode(), DocViewMode::Edgeless);

        assert!(pane.go_back());
        assert_eq!(pane.active_tab().id, tab_id);
        assert_eq!(pane.active_route(), &doc_a);
        assert_eq!(pane.active_mode(), DocViewMode::Page);

        assert!(pane.go_forward());
        assert_eq!(pane.active_tab().id, tab_id);
        assert_eq!(pane.active_route(), &doc_b);
        assert_eq!(pane.active_mode(), DocViewMode::Edgeless);
    }

    #[test]
    fn split_view_independent_pane_history_and_opposite_mode_split() {
        let mut layout = SplitLayout::single(
            test_scope(),
            DesktopRoute::Doc("doc-arch".into()),
            DocViewMode::Page,
        );
        assert!(!layout.is_split());

        // Split same doc into right pane in Edgeless mode.
        layout.split_active_doc_opposite_mode(test_scope());
        assert!(layout.is_split());
        assert_eq!(layout.panes.len(), 2);
        assert_eq!(layout.panes[0].active_mode(), DocViewMode::Page);
        assert_eq!(layout.panes[1].active_mode(), DocViewMode::Edgeless);
        assert_eq!(
            layout.panes[0].active_route(),
            layout.panes[1].active_route()
        );

        // Navigate pane 0 independently and verify pane 1 history is untouched.
        layout.panes[0].navigate(test_scope(), DesktopRoute::Doc("doc-sync".into()), None);
        assert_eq!(
            layout.panes[0].active_route(),
            &DesktopRoute::Doc("doc-sync".into())
        );
        assert!(layout.panes[0].can_go_back());
        assert!(!layout.panes[1].can_go_back());

        // Back / Forward on pane 0.
        assert!(layout.panes[0].go_back());
        assert_eq!(
            layout.panes[0].active_route(),
            &DesktopRoute::Doc("doc-arch".into())
        );
        assert!(layout.panes[0].can_go_forward());
        assert!(layout.panes[0].go_forward());
        assert_eq!(
            layout.panes[0].active_route(),
            &DesktopRoute::Doc("doc-sync".into())
        );

        // Ratio clamp and closing split pane.
        layout.set_split_ratio(0.95);
        assert!((layout.split_ratio - SplitLayout::MAX_RATIO).abs() < 1e-6);
        assert!(layout.close_pane(1));
        assert!(!layout.is_split());
        assert!(!layout.close_pane(0));
    }

    #[test]
    fn app_tab_shortcuts_cycle_select_close_priority_and_undo_stack() {
        let doc = |id: &str| DesktopRoute::Doc(id.into());
        let scope = test_scope();
        let mut layout = SplitLayout::single(scope.clone(), doc("a"), DocViewMode::Page);
        layout.panes[0].push_tab(scope.clone(), doc("b"), DocViewMode::Page);
        layout.panes[0].push_tab(scope.clone(), doc("c"), DocViewMode::Page);
        layout.sync_app_tab();
        assert_eq!(layout.panes[0].active_route(), &doc("c"));

        // Cycling wraps in both directions.
        assert!(layout.cycle_app_tab(true));
        assert_eq!(layout.panes[0].active_route(), &doc("a"));
        assert!(layout.cycle_app_tab(false));
        assert_eq!(layout.panes[0].active_route(), &doc("c"));

        // 1..8 selects exact index (clamped or false when out of range), 9 selects last.
        assert!(layout.select_app_tab_shortcut(1));
        assert_eq!(layout.panes[0].active_route(), &doc("a"));
        assert!(!layout.select_app_tab_shortcut(7));
        assert!(layout.select_app_tab_shortcut(9));
        assert_eq!(layout.panes[0].active_route(), &doc("c"));

        // Close priority: split pane -> unpinned tab -> single unpinned resets to AllDocs -> pinned never closes.
        let _ = layout.open_in_split(scope.clone(), doc("split"), DocViewMode::Page);
        assert!(layout.is_split());
        assert!(layout.close_active_view_or_tab(scope.clone()));
        assert!(!layout.is_split());
        assert_eq!(layout.panes[0].tabs.len(), 3);

        assert!(layout.close_active_view_or_tab(scope.clone()));
        assert_eq!(layout.panes[0].tabs.len(), 2);
        assert!(layout.reopen_closed_tab(scope.clone(), |_| true));
        assert_eq!(layout.panes[0].tabs.len(), 3);
        assert_eq!(layout.panes[0].active_route(), &doc("c"));

        // Single unpinned tab resets to AllDocs; already AllDocs single tab is untouched.
        assert!(layout.close_active_view_or_tab(scope.clone()));
        assert!(layout.close_active_view_or_tab(scope.clone()));
        assert_eq!(layout.panes[0].tabs.len(), 1);
        assert!(layout.close_active_view_or_tab(scope.clone()));
        assert_eq!(layout.panes[0].active_route(), &DesktopRoute::AllDocs);
        assert!(!layout.close_active_view_or_tab(scope.clone()));

        // Pinned tab cannot be closed via close_active_view_or_tab.
        layout.panes[0].push_tab(scope.clone(), doc("pin"), DocViewMode::Page);
        layout.sync_app_tab();
        let pin_id = layout.panes[0].tabs[1].id;
        layout.set_app_tab_pinned(pin_id, true);
        assert!(!layout.close_active_view_or_tab(scope.clone()));
        assert_eq!(layout.panes[0].tabs[0].route, doc("pin"));

        // Closed tab history skips trashed docs and stays bounded to 16 entries.
        let mut many = SplitLayout::single(scope.clone(), DesktopRoute::AllDocs, DocViewMode::Page);
        for i in 0..20 {
            let id = format!("d-{i}");
            many.panes[0].push_tab(scope.clone(), doc(&id), DocViewMode::Page);
            many.sync_app_tab();
            assert!(many.close_active_view_or_tab(scope.clone()));
        }
        assert_eq!(many.closed_tabs.len(), super::MAX_CLOSED_TABS);
        // Trashed top entry ("d-19") is skipped in favor of "d-18".
        assert!(many.reopen_closed_tab(scope.clone(), |id| id != "d-19"));
        assert_eq!(many.panes[0].active_route(), &doc("d-18"));

        // Active doc links.
        assert_eq!(
            many.active_doc_link("ws1", "https://app.example", false)
                .as_deref(),
            Some("https://app.example/workspace/ws1/d-18")
        );
        many.panes[0].navigate(scope.clone(), DesktopRoute::AllDocs, None);
        assert!(
            many.active_doc_link("ws1", "https://app.example", false)
                .is_none()
        );

        // Preflight guard matches whether an app-tab action actually navigates or mutates.
        let mut guard = SplitLayout::single(scope.clone(), doc("only"), DocViewMode::Page);
        assert!(guard.can_apply_app_tab_action(1, |_| true));
        assert!(guard.can_apply_app_tab_action(2, |_| true));
        assert!(!guard.can_apply_app_tab_action(3, |_| true));
        assert!(!guard.can_apply_app_tab_action(4, |_| true));
        assert!(!guard.can_apply_app_tab_action(5, |_| true));
        assert!(!guard.can_apply_app_tab_action(11, |_| true));
        assert!(!guard.can_apply_app_tab_action(18, |_| true));
        assert!(!guard.can_apply_app_tab_action(19, |_| true));
        assert!(!guard.select_app_tab_shortcut(1));
        assert!(!guard.select_app_tab_shortcut(9));
        let only_id = guard.panes[0].tabs[0].id;
        guard.set_app_tab_pinned(only_id, true);
        assert!(!guard.can_apply_app_tab_action(2, |_| true));
        guard.panes[0].push_tab(scope, doc("second"), DocViewMode::Page);
        guard.sync_app_tab();
        assert!(guard.can_apply_app_tab_action(4, |_| true));
        assert!(guard.can_apply_app_tab_action(11, |_| true));
        assert!(!guard.can_apply_app_tab_action(12, |_| true));
    }
}
