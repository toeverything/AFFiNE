//! Tabs, navigation history, and viewport state for one pane.

use std::collections::{BTreeMap, BTreeSet};

use affine_client::{DirectKind, NavEntry, NavHistory, NavTarget, Origin, Scope};
use blocksuite_editor::{block_flow::BlockFlow, edgeless::EdgelessCanvasState};

/// Unique identifier for a workbench pane.
pub type PaneId = u64;

/// Viewing mode for a document inside a pane.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DocViewMode {
    #[default]
    Page,
    Edgeless,
}

impl DocViewMode {
    pub const fn toggle(self) -> Self {
        match self {
            Self::Page => Self::Edgeless,
            Self::Edgeless => Self::Page,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Page => "Page",
            Self::Edgeless => "Edgeless",
        }
    }
}

/// Destination shown inside a desktop workbench tab.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DesktopRoute {
    Doc(String),
    AllDocs,
    Journals,
    Collection(String),
    Tag(String),
    Trash,
    Contributed(String),
}

impl DesktopRoute {
    pub fn doc_id(&self) -> Option<&str> {
        match self {
            Self::Doc(id) => Some(id.as_str()),
            _ => None,
        }
    }

    pub fn contributed_id(&self) -> Option<&str> {
        match self {
            Self::Contributed(id) => Some(id.as_str()),
            _ => None,
        }
    }

    pub fn to_nav_target(&self) -> NavTarget {
        match self {
            Self::Doc(id) => NavTarget::Doc(id.clone()),
            Self::AllDocs => NavTarget::AllDocs,
            Self::Journals => NavTarget::Journals,
            Self::Collection(id) => NavTarget::Collection(id.clone()),
            Self::Tag(tag) => NavTarget::Tag(tag.clone()),
            Self::Trash => NavTarget::Trash,
            Self::Contributed(_) => NavTarget::Home,
        }
    }

    /// The workbench has no page for home, search, settings, or a folder: they show All Docs.
    pub fn from_nav_target(target: &NavTarget) -> Self {
        match target {
            NavTarget::Doc(id) => Self::Doc(id.clone()),
            NavTarget::AllDocs
            | NavTarget::Home
            | NavTarget::Search
            | NavTarget::Settings
            | NavTarget::Folder(_) => Self::AllDocs,
            NavTarget::Journals => Self::Journals,
            NavTarget::Collection(id) => Self::Collection(id.clone()),
            NavTarget::Tag(tag) => Self::Tag(tag.clone()),
            NavTarget::Trash => Self::Trash,
        }
    }
}

/// One open tab inside a [`PaneState`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TabItem {
    pub id: u64,
    pub route: DesktopRoute,
    pub mode: DocViewMode,
    /// Pinned tabs come before the other tabs.
    pub pinned: bool,
}

/// State of a single workbench pane (independent tabs, history stack, scroll, and canvas camera).
pub struct PaneState {
    pub id: PaneId,
    pub tabs: Vec<TabItem>,
    pub active_tab: usize,
    pub history: NavHistory,
    pub scroll_y: f32,
    pub block_flow: BlockFlow,
    pub edgeless: EdgelessCanvasState,
    pub(crate) journal_week_reset_rev: u64,
    next_tab_id: u64,
    inactive_history: BTreeMap<
        u64,
        (
            NavHistory,
            BTreeMap<u64, DocViewMode>,
            BTreeMap<u64, String>,
        ),
    >,
    active_history_modes: BTreeMap<u64, DocViewMode>,
    active_history_contributed: BTreeMap<u64, String>,
}

impl PaneState {
    pub fn new(id: PaneId, scope: Scope, initial_route: DesktopRoute, mode: DocViewMode) -> Self {
        let mut history = NavHistory::default();
        let (target, origin) = (
            initial_route.to_nav_target(),
            Origin::Direct(DirectKind::Home),
        );
        let seq = history.push(scope, target, origin, None);
        let active_history_contributed = initial_route
            .contributed_id()
            .map(|cid| BTreeMap::from([(seq, cid.to_owned())]))
            .unwrap_or_default();
        let tab = TabItem {
            id: 1,
            route: initial_route,
            mode,
            pinned: false,
        };
        Self {
            id,
            tabs: vec![tab],
            active_tab: 0,
            history,
            scroll_y: 0.0,
            block_flow: BlockFlow::new(),
            edgeless: EdgelessCanvasState::new(),
            journal_week_reset_rev: 0,
            next_tab_id: 2,
            inactive_history: BTreeMap::new(),
            active_history_modes: BTreeMap::from([(seq, mode)]),
            active_history_contributed,
        }
    }

    pub fn active_tab(&self) -> &TabItem {
        &self.tabs[self.active_tab]
    }

    pub fn active_tab_mut(&mut self) -> &mut TabItem {
        &mut self.tabs[self.active_tab]
    }

    pub fn active_route(&self) -> &DesktopRoute {
        &self.active_tab().route
    }

    pub fn active_mode(&self) -> DocViewMode {
        self.active_tab().mode
    }

    pub(crate) fn bump_journal_week_reset(&mut self) {
        self.journal_week_reset_rev = self.journal_week_reset_rev.wrapping_add(1);
    }

    fn reset_viewport(&mut self) {
        self.scroll_y = 0.0;
        self.edgeless.camera_initialized = false;
    }

    pub fn set_mode(&mut self, mode: DocViewMode) {
        self.active_tab_mut().mode = mode;
        if let Some(seq) = self.history.current().map(|entry| entry.seq) {
            self.active_history_modes.insert(seq, mode);
        }
        if mode == DocViewMode::Edgeless {
            self.edgeless.camera_initialized = false;
        }
    }

    fn record_history(
        &mut self,
        scope: Scope,
        target: NavTarget,
        mode: DocViewMode,
        contributed: Option<String>,
    ) {
        let seq = self
            .history
            .push(scope, target, Origin::Direct(DirectKind::AllDocs), None);
        self.active_history_modes.insert(seq, mode);
        if let Some(cid) = contributed {
            self.active_history_contributed.insert(seq, cid);
        }
        let history = &self.history;
        self.active_history_modes
            .retain(|s, _| history.entry_by_seq(*s).is_some());
        self.active_history_contributed
            .retain(|s, _| history.entry_by_seq(*s).is_some());
    }

    /// Navigate the active tab to `route`, pushing onto this pane's independent `NavHistory`.
    pub fn navigate(&mut self, scope: Scope, route: DesktopRoute, mode: Option<DocViewMode>) {
        if self.active_tab().route == route && mode.is_none_or(|m| m == self.active_tab().mode) {
            return;
        }
        let target = route.to_nav_target();
        let contributed = route.contributed_id().map(str::to_owned);
        let active_mode = mode.unwrap_or_else(|| self.active_tab().mode);
        let tab = self.active_tab_mut();
        (tab.route, tab.mode) = (route, active_mode);
        self.reset_viewport();
        self.record_history(scope, target, active_mode, contributed);
    }

    /// Open `route` in a new tab (or focus an existing tab with the same route & mode).
    pub fn open_tab(&mut self, scope: Scope, route: DesktopRoute, mode: DocViewMode) {
        if let Some(pos) = self
            .tabs
            .iter()
            .position(|t| t.route == route && t.mode == mode)
        {
            let already_active = self.active_tab == pos;
            self.select_tab(pos);
            let target = route.to_nav_target();
            let contributed = route.contributed_id().map(str::to_owned);
            let same_current = self.history.current().is_some_and(|entry| {
                entry.target == target
                    && self.active_history_contributed.get(&entry.seq) == contributed.as_ref()
            });
            if !same_current {
                self.active_tab_mut().mode = mode;
                self.record_history(scope, target, mode, contributed);
            } else if already_active {
                self.history.touch_current_visit();
            }
            return;
        }
        self.push_tab(scope, route, mode);
    }

    pub(crate) fn push_tab(&mut self, scope: Scope, route: DesktopRoute, mode: DocViewMode) {
        self.add_tab(scope, route, mode, false, true);
    }

    pub(crate) fn push_background_tab(
        &mut self,
        scope: Scope,
        route: DesktopRoute,
        mode: DocViewMode,
    ) -> u64 {
        self.add_tab(scope, route, mode, false, false)
    }

    /// Add a tab at the end of its pinned or unpinned group and return its ID.
    pub(super) fn add_tab(
        &mut self,
        scope: Scope,
        route: DesktopRoute,
        mode: DocViewMode,
        pinned: bool,
        select: bool,
    ) -> u64 {
        let id = self.next_tab_id;
        self.next_tab_id += 1;
        let index = if pinned {
            self.pinned_count()
        } else {
            self.tabs.len()
        };
        let target = route.to_nav_target();
        let contributed = route.contributed_id().map(str::to_owned);
        self.tabs.insert(
            index,
            TabItem {
                id,
                route,
                mode,
                pinned,
            },
        );
        if index <= self.active_tab {
            self.active_tab += 1;
        }
        if select {
            self.select_tab(index);
            self.record_history(scope, target, mode, contributed);
        } else {
            let mut history = NavHistory::default();
            let seq = history.push(scope, target, Origin::Direct(DirectKind::AllDocs), None);
            let contributed_map = contributed
                .map(|cid| BTreeMap::from([(seq, cid)]))
                .unwrap_or_default();
            self.inactive_history.insert(
                id,
                (history, BTreeMap::from([(seq, mode)]), contributed_map),
            );
        }
        id
    }

    fn pinned_count(&self) -> usize {
        self.tabs.iter().take_while(|tab| tab.pinned).count()
    }

    /// Pin or unpin the tab at `idx`. The tab moves to the end of the pinned tabs, which is
    /// also the start of the unpinned tabs.
    pub fn set_tab_pinned(&mut self, idx: usize, pinned: bool) {
        if self.tabs.get(idx).is_none_or(|tab| tab.pinned == pinned) {
            return;
        }
        let active = self.active_tab().id;
        let mut tab = self.tabs.remove(idx);
        tab.pinned = pinned;
        let index = self.pinned_count();
        self.tabs.insert(index, tab);
        self.active_tab = self.tab_index(active).unwrap_or(0);
    }

    pub(crate) fn tab_index(&self, id: u64) -> Option<usize> {
        self.tabs.iter().position(|tab| tab.id == id)
    }

    /// Close every tab except `idx` and the pinned tabs, and select `idx`.
    pub fn close_other_tabs(&mut self, idx: usize) {
        let Some(keep) = self.tabs.get(idx).map(|tab| tab.id) else {
            return;
        };
        self.select_tab(idx);
        self.tabs.retain(|tab| tab.id == keep || tab.pinned);
        let tabs = &self.tabs;
        self.inactive_history
            .retain(|id, _| tabs.iter().any(|tab| tab.id == *id));
        self.active_tab = self.tab_index(keep).unwrap_or(0);
    }

    pub fn select_tab(&mut self, idx: usize) {
        if idx < self.tabs.len() && idx != self.active_tab {
            let next_id = self.tabs[idx].id;
            let prev_id = self.active_tab().id;
            let (history, modes, contributed) =
                self.inactive_history.remove(&next_id).unwrap_or_default();
            let old = (
                std::mem::replace(&mut self.history, history),
                std::mem::replace(&mut self.active_history_modes, modes),
                std::mem::replace(&mut self.active_history_contributed, contributed),
            );
            self.inactive_history.insert(prev_id, old);
            self.active_tab = idx;
            self.history.touch_current_visit();
            self.reset_viewport();
        }
    }

    pub(crate) fn history_entries(&self) -> impl Iterator<Item = &NavEntry> {
        let inactive = self
            .inactive_history
            .values()
            .flat_map(|(h, _, _)| h.entries());
        self.history.entries().iter().chain(inactive)
    }

    /// Close tab at `idx`; keeps at least one tab open (returns `true` if closed).
    pub fn close_tab(&mut self, idx: usize) -> bool {
        if self.tabs.len() <= 1 || idx >= self.tabs.len() {
            return false;
        }
        if idx == self.active_tab {
            let next = if idx + 1 < self.tabs.len() {
                idx + 1
            } else {
                idx - 1
            };
            self.select_tab(next);
        }
        let closed = self.tabs.remove(idx);
        self.inactive_history.remove(&closed.id);
        if idx < self.active_tab {
            self.active_tab -= 1;
        }
        true
    }

    /// Cycle to the next (`forward`) or previous app tab when multiple tabs exist.
    pub(crate) fn select_prev_or_next_tab(&mut self, forward: bool) -> bool {
        let len = self.tabs.len();
        if len <= 1 {
            return false;
        }
        let next = if forward {
            (self.active_tab + 1) % len
        } else if self.active_tab == 0 {
            len - 1
        } else {
            self.active_tab - 1
        };
        self.select_tab(next);
        true
    }

    /// Switch to tab `1..=8` (0-based `0..=7`) or `9` (always the last tab).
    fn target_tab_index(&self, number: usize) -> Option<usize> {
        let idx = match number {
            1..=8 => number - 1,
            9 => self.tabs.len().checked_sub(1)?,
            _ => return None,
        };
        (idx < self.tabs.len() && idx != self.active_tab).then_some(idx)
    }

    pub(crate) fn can_select_tab_by_number(&self, number: usize) -> bool {
        self.target_tab_index(number).is_some()
    }

    pub(crate) fn select_tab_by_number(&mut self, number: usize) -> bool {
        let Some(idx) = self.target_tab_index(number) else {
            return false;
        };
        self.select_tab(idx);
        true
    }

    /// When a single unpinned tab is closed, reset it to `AllDocs` and return its previous route.
    pub(crate) fn reset_active_tab_to_all_docs(
        &mut self,
        scope: Scope,
    ) -> Option<(DesktopRoute, DocViewMode)> {
        let active = self.active_tab();
        if active.pinned || active.route == DesktopRoute::AllDocs {
            return None;
        }
        let previous = (active.route.clone(), active.mode);
        self.navigate(scope, DesktopRoute::AllDocs, Some(DocViewMode::Page));
        Some(previous)
    }

    pub fn can_go_back(&self) -> bool {
        self.history.can_back()
    }

    pub fn can_go_forward(&self) -> bool {
        self.history.can_forward()
    }

    fn step_history(&mut self, forward: bool) -> bool {
        let entry = if forward {
            self.history.forward()
        } else {
            self.history.back()
        };
        let Some(entry) = entry.cloned() else {
            return false;
        };
        let mode = self.active_history_modes.get(&entry.seq).copied();
        let contributed = self.active_history_contributed.get(&entry.seq).cloned();
        let tab = self.active_tab_mut();
        tab.route = match contributed {
            Some(id) => DesktopRoute::Contributed(id),
            None => DesktopRoute::from_nav_target(&entry.target),
        };
        if let Some(mode) = mode {
            tab.mode = mode;
        }
        self.reset_viewport();
        true
    }

    /// Step backward in this pane's independent history (`Alt/Cmd+[`).
    pub fn go_back(&mut self) -> bool {
        self.step_history(false)
    }

    /// Step forward in this pane's independent history (`Alt/Cmd+]`).
    pub fn go_forward(&mut self) -> bool {
        self.step_history(true)
    }

    pub(super) fn retain_doc_routes(&mut self, scope: &Scope, openable: &impl Fn(&str) -> bool) {
        for (history, modes, contributed) in std::iter::once((
            &mut self.history,
            &mut self.active_history_modes,
            &mut self.active_history_contributed,
        ))
        .chain(
            self.inactive_history
                .values_mut()
                .map(|(h, m, c)| (h, m, c)),
        ) {
            let invalid: BTreeSet<_> = history
                .entries()
                .iter()
                .filter_map(|e| {
                    e.target
                        .doc_id()
                        .filter(|id| !openable(id))
                        .map(str::to_owned)
                })
                .collect();
            for id in invalid {
                history.remove_target(scope, &NavTarget::Doc(id));
            }
            modes.retain(|seq, _| history.entry_by_seq(*seq).is_some());
            contributed.retain(|seq, _| history.entry_by_seq(*seq).is_some());
        }
        let active_removed = self.active_route().doc_id().is_some_and(|id| !openable(id));
        let ensure_all_docs = |history: &mut NavHistory, modes: &mut BTreeMap<u64, DocViewMode>| {
            if history
                .current()
                .is_none_or(|entry| entry.target != NavTarget::AllDocs)
            {
                let target = NavTarget::AllDocs;
                let origin = Origin::Direct(DirectKind::AllDocs);
                let seq = history.push(scope.clone(), target, origin, None);
                modes.insert(seq, DocViewMode::Page);
            }
        };
        for tab in &mut self.tabs {
            if tab.route.doc_id().is_some_and(|id| !openable(id)) {
                (tab.route, tab.mode) = (DesktopRoute::AllDocs, DocViewMode::Page);
                if let Some((history, modes, _)) = self.inactive_history.get_mut(&tab.id) {
                    ensure_all_docs(history, modes);
                }
            }
        }
        if active_removed {
            ensure_all_docs(&mut self.history, &mut self.active_history_modes);
            self.reset_viewport();
        }
    }

    pub(super) fn has_contributed_routes(&self) -> bool {
        self.tabs
            .iter()
            .any(|tab| matches!(tab.route, DesktopRoute::Contributed(_)))
            || !self.active_history_contributed.is_empty()
            || self
                .inactive_history
                .values()
                .any(|(_, _, contributed)| !contributed.is_empty())
    }

    pub(super) fn retain_contributed_routes(
        &mut self,
        scope: &Scope,
        valid: &impl Fn(&str) -> bool,
    ) {
        for (_, _, contributed) in std::iter::once((
            &mut self.history,
            &mut self.active_history_modes,
            &mut self.active_history_contributed,
        ))
        .chain(
            self.inactive_history
                .values_mut()
                .map(|(h, m, c)| (h, m, c)),
        ) {
            contributed.retain(|_, id| valid(id));
        }
        let active_removed = self
            .active_route()
            .contributed_id()
            .is_some_and(|id| !valid(id));
        let ensure_all_docs =
            |history: &mut NavHistory,
             modes: &mut BTreeMap<u64, DocViewMode>,
             contributed: &mut BTreeMap<u64, String>| {
                if history.current().is_none_or(|entry| {
                    entry.target != NavTarget::AllDocs || contributed.contains_key(&entry.seq)
                }) {
                    let target = NavTarget::AllDocs;
                    let origin = Origin::Direct(DirectKind::AllDocs);
                    let seq = history.push(scope.clone(), target, origin, None);
                    modes.insert(seq, DocViewMode::Page);
                    contributed.remove(&seq);
                }
            };
        for tab in &mut self.tabs {
            if tab.route.contributed_id().is_some_and(|id| !valid(id)) {
                (tab.route, tab.mode) = (DesktopRoute::AllDocs, DocViewMode::Page);
                if let Some((history, modes, contributed)) = self.inactive_history.get_mut(&tab.id)
                {
                    ensure_all_docs(history, modes, contributed);
                }
            }
        }
        if active_removed {
            ensure_all_docs(
                &mut self.history,
                &mut self.active_history_modes,
                &mut self.active_history_contributed,
            );
            self.reset_viewport();
        }
    }

    /// Exchange the tabs with `other`. Each pane keeps the route and mode that it shows.
    pub(super) fn swap_tab_strip(&mut self, other: &mut Self) {
        let mine = (self.active_route().clone(), self.active_mode());
        let theirs = (other.active_route().clone(), other.active_mode());
        std::mem::swap(&mut self.tabs, &mut other.tabs);
        std::mem::swap(&mut self.active_tab, &mut other.active_tab);
        std::mem::swap(&mut self.inactive_history, &mut other.inactive_history);
        std::mem::swap(&mut self.next_tab_id, &mut other.next_tab_id);
        let tab = self.active_tab_mut();
        (tab.route, tab.mode) = mine;
        let tab = other.active_tab_mut();
        (tab.route, tab.mode) = theirs;
    }

    pub(super) fn take_tabs_from(&mut self, mut closed: Self) {
        closed.active_tab_mut().route = self.active_route().clone();
        closed.active_tab_mut().mode = self.active_mode();
        self.tabs = closed.tabs;
        self.active_tab = closed.active_tab;
        self.inactive_history = closed.inactive_history;
        self.next_tab_id = closed.next_tab_id;
    }
}
