//! Quick Search results, commands, and keyboard selection.

use std::{cell::Cell, ops::Deref, rc::Rc};

use affine_client::Scope;
use affine_client::search::BlockSearchHit;
use affine_i18n::Key;
use affine_store::directory::DocMode;
use ui::{Bounds, Context, Pixels, Point, Window};
use ui_i18n::Locale;

use crate::{
    DesktopAppState, ThemePreference,
    doc_store::{DesktopDocStore, PageWidth},
    split_view::{DesktopRoute, DocViewMode, SplitLayout},
    state::NavigationScope,
    workbench::DesktopShellView,
};

mod modal;
mod modal_helpers;
mod query;

pub(crate) use modal::render_quick_search_modal;

/// Built-in command actions available from `Cmd/Ctrl+K`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QuickCommandId {
    NewPage,
    NewEdgeless,
    /// Set the width of the page in the active pane.
    SetPageWidth(PageWidth),
    ColorMode(ThemePreference),
    FilterDocsByTag,
    OpenTodayJournal,
    ToggleSidebar,
}

impl QuickCommandId {
    pub const fn label(self) -> &'static str {
        match self {
            Self::NewPage => "New Page",
            Self::NewEdgeless => "New Edgeless Whiteboard",
            Self::SetPageWidth(PageWidth::Standard) => "Change current page width to standard",
            Self::SetPageWidth(PageWidth::Full) => "Change current page width to full width",
            Self::ColorMode(ThemePreference::System) => "Change colour mode to System",
            Self::ColorMode(ThemePreference::Dark) => "Change colour mode to Dark",
            Self::ColorMode(ThemePreference::Light) => "Change colour mode to Light",
            Self::FilterDocsByTag => "Filter docs by tag",
            Self::OpenTodayJournal => "Open Today's Journal",
            Self::ToggleSidebar => "Toggle Sidebar",
        }
    }

    pub fn localized_label(self, locale: Locale) -> &'static str {
        crate::locale_format::quick_command_label(locale, self)
    }

    pub fn label_for_sidebar(self, locale: Locale, sidebar_open: bool) -> &'static str {
        match self {
            Self::ToggleSidebar => {
                if sidebar_open {
                    Key::DesktopMenuCollapseSidebar.t(locale)
                } else {
                    Key::DesktopMenuExpandSidebar.t(locale)
                }
            }
            _ => self.localized_label(locale),
        }
    }

    pub const fn shortcut(self) -> &'static str {
        match self {
            Self::ToggleSidebar => "$mod+/",
            _ => "",
        }
    }

    /// The commands in their list order. `page_width` is the width that the page in the
    /// active pane can change to, if the pane shows an editable page.
    fn available(
        color_mode: ThemePreference,
        page_width: Option<PageWidth>,
    ) -> impl Iterator<Item = Self> {
        [Self::NewPage, Self::NewEdgeless]
            .into_iter()
            .chain(page_width.map(Self::SetPageWidth))
            .chain(
                [
                    ThemePreference::System,
                    ThemePreference::Dark,
                    ThemePreference::Light,
                ]
                .into_iter()
                .filter(move |mode| *mode != color_mode)
                .map(Self::ColorMode),
            )
            .chain([
                Self::FilterDocsByTag,
                Self::OpenTodayJournal,
                Self::ToggleSidebar,
            ])
    }
}

/// Commands that change the workbench or open a window-level surface.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellCommand {
    AllDocs,
    Collections,
    Tags,
    Workspaces,
    Settings,
    AccountSettings,
    Trash,
}

impl ShellCommand {
    const ALL: [Self; 7] = [
        Self::AllDocs,
        Self::Collections,
        Self::Tags,
        Self::Workspaces,
        Self::Settings,
        Self::AccountSettings,
        Self::Trash,
    ];

    fn label(self, locale: Locale) -> &'static str {
        match self {
            Self::AllDocs => Key::ShellWorkbenchCmdGotoAll,
            Self::Collections => Key::ShellWorkbenchCmdGotoCollectionList,
            Self::Tags => Key::ShellWorkbenchCmdGotoTagList,
            Self::Workspaces => Key::ShellWorkbenchCmdGotoWorkspace,
            Self::Settings => Key::ShellWorkbenchCmdOpenSettings,
            Self::AccountSettings => Key::DesktopMenuAccountSettings,
            Self::Trash => Key::ShellWorkbenchCmdGotoTrash,
        }
        .t(locale)
    }
}

/// One selectable entry in the QuickSearch results list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum QuickSearchItem {
    Doc {
        doc_id: String,
        title: String,
        summary: String,
        recent: bool,
    },
    Block {
        hit: BlockSearchHit,
        title: String,
        updated_at_ms: i64,
    },
    Collection {
        collection_id: String,
        name: String,
        doc_count: usize,
    },
    /// The tag name is the route key. Read the display name from the tag definition.
    Tag {
        tag_name: String,
        doc_count: usize,
    },
    Command(QuickCommandId),
    ShellCommand(ShellCommand),
}

impl QuickSearchItem {
    pub(crate) fn group_for_query(&self, has_query: bool) -> &'static str {
        match self {
            Self::Doc { recent: true, .. } => "Recent",
            Self::Doc { .. } | Self::Block { .. } => "Docs",
            Self::Collection { .. } => "Collections",
            Self::Tag { .. } => "Tags",
            Self::Command(QuickCommandId::NewPage | QuickCommandId::NewEdgeless) if has_query => {
                "Creation"
            }
            Self::Command(_) | Self::ShellCommand(_) => "Actions",
        }
    }

    fn same_target(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Doc { doc_id: a, .. }, Self::Doc { doc_id: b, .. }) => a == b,
            (Self::Block { hit: a, .. }, Self::Block { hit: b, .. }) => {
                a.doc_id == b.doc_id && a.block_id == b.block_id
            }
            (
                Self::Collection {
                    collection_id: a, ..
                },
                Self::Collection {
                    collection_id: b, ..
                },
            ) => a == b,
            (Self::Tag { tag_name: a, .. }, Self::Tag { tag_name: b, .. }) => a == b,
            (Self::Command(a), Self::Command(b)) => a == b,
            (Self::ShellCommand(a), Self::ShellCommand(b)) => a == b,
            _ => false,
        }
    }

    /// Return the heading for this item in the current search mode.
    pub fn localized_group_for_query(&self, locale: Locale, has_query: bool) -> &'static str {
        match self {
            Self::Doc { recent: true, .. } => Key::ShellWorkbenchQsGroupRecent.t(locale),
            Self::Doc { .. } | Self::Block { .. } => Key::ShellWorkbenchQsGroupDocs.t(locale),
            Self::Collection { .. } => Key::ShellWorkbenchQsGroupCollections.t(locale),
            Self::Tag { .. } => Key::ShellWorkbenchQsGroupTags.t(locale),
            Self::Command(QuickCommandId::NewPage | QuickCommandId::NewEdgeless) if has_query => {
                Key::DesktopMenuQsCreationGroup.t(locale)
            }
            Self::Command(_) | Self::ShellCommand(_) => Key::ShellWorkbenchQsGroupActions.t(locale),
        }
    }
}

/// Cached Quick Search results paired with cumulative row-end offsets.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct QuickSearchItems {
    items: Rc<[QuickSearchItem]>,
    row_ends: Rc<[f32]>,
}

impl QuickSearchItems {
    fn new(items: Rc<[QuickSearchItem]>, row_ends: Rc<[f32]>) -> Self {
        Self { items, row_ends }
    }

    pub(crate) fn into_parts(self) -> (Rc<[QuickSearchItem]>, Rc<[f32]>) {
        (self.items, self.row_ends)
    }

    pub(crate) fn row_ends(&self) -> &[f32] {
        &self.row_ends
    }
}

impl Deref for QuickSearchItems {
    type Target = [QuickSearchItem];

    fn deref(&self) -> &Self::Target {
        &self.items
    }
}

impl IntoIterator for QuickSearchItems {
    type Item = QuickSearchItem;
    type IntoIter = QuickSearchItemsIter;

    fn into_iter(self) -> Self::IntoIter {
        QuickSearchItemsIter {
            items: self.items,
            index: 0,
        }
    }
}

/// Owned iterator over cached Quick Search items that clones only yielded entries.
pub(crate) struct QuickSearchItemsIter {
    items: Rc<[QuickSearchItem]>,
    index: usize,
}

impl Iterator for QuickSearchItemsIter {
    type Item = QuickSearchItem;

    fn next(&mut self) -> Option<Self::Item> {
        let item = self.items.get(self.index)?.clone();
        self.index += 1;
        Some(item)
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let len = self.items.len().saturating_sub(self.index);
        (len, Some(len))
    }

    fn nth(&mut self, n: usize) -> Option<Self::Item> {
        let next = self.index.checked_add(n)?;
        let item = self.items.get(next).cloned();
        self.index = next.saturating_add(1).min(self.items.len());
        item
    }
}

impl ExactSizeIterator for QuickSearchItemsIter {}

/// Interactive state for the `Cmd/Ctrl+K` QuickSearch modal.
#[derive(Clone, Debug, PartialEq)]
pub struct QuickSearchState {
    pub open: bool,
    pub query: String,
    pub tag_filter_mode: bool,
    pub selected_index: usize,
    pub scroll_y: f32,
    pub(crate) last_pointer_pos: Option<Point<Pixels>>,
    pub(crate) text_bounds: Option<Bounds<Pixels>>,
    /// The color mode when the palette opened, which its commands leave out.
    pub(crate) color_mode: ThemePreference,
    /// Resolved workbench locale for command matching and display.
    pub(crate) locale: Locale,
    sidebar_open: Cell<bool>,
    pub(crate) account_settings_available: bool,
    pub(crate) explorer_overview_request: Cell<Option<(u64, u64, crate::views_extra::Destination)>>,
    block_query: BlockQuery,
    block_source: Option<BlockSearchSource>,
    results_cache: query::QuickSearchCacheSlot,
}

impl Default for QuickSearchState {
    fn default() -> Self {
        Self {
            open: false,
            query: String::new(),
            tag_filter_mode: false,
            selected_index: 0,
            scroll_y: 0.0,
            last_pointer_pos: None,
            text_bounds: None,
            color_mode: ThemePreference::default(),
            locale: Locale::default(),
            sidebar_open: Cell::new(true),
            account_settings_available: false,
            explorer_overview_request: Cell::default(),
            block_query: BlockQuery::default(),
            block_source: None,
            results_cache: query::QuickSearchCacheSlot::default(),
        }
    }
}

impl QuickSearchState {
    fn reset_session(&mut self) {
        self.block_query.reset();
        self.query.clear();
        self.last_pointer_pos = None;
        self.selected_index = 0;
        self.scroll_y = 0.0;
    }

    pub fn open(&mut self) {
        self.reset_session();
        self.open = true;
        self.tag_filter_mode = false;
        self.text_bounds = None;
    }

    pub fn close(&mut self) {
        self.reset_session();
        self.results_cache.clear();
        self.open = false;
        self.tag_filter_mode = false;
        self.text_bounds = None;
    }

    pub fn enter_tag_filter_mode(&mut self) {
        self.reset_session();
        self.tag_filter_mode = true;
    }

    pub fn exit_tag_filter_mode(&mut self) {
        self.reset_session();
        self.tag_filter_mode = false;
    }

    pub fn set_query(&mut self, query: impl Into<String>) {
        self.block_query.reset();
        self.query = query.into();
        self.selected_index = 0;
        self.scroll_y = 0.0;
    }

    fn has_query(&self) -> bool {
        !self.tag_filter_mode && !self.query.trim().is_empty()
    }

    pub fn set_sidebar_open(&self, open: bool) {
        self.sidebar_open.set(open);
    }

    pub(crate) fn clear_block_matches(&mut self) {
        self.block_query.reset();
    }

    pub fn set_block_search_source(&mut self, source: Option<BlockSearch>) {
        self.block_query.reset();
        self.block_source = source.map(BlockSearchSource);
    }

    pub fn move_selection(&mut self, delta: isize, total: usize) {
        if total == 0 {
            self.selected_index = 0;
            return;
        }
        self.block_query.selection_moved = true;
        let cur = self.selected_index.min(total - 1) as isize;
        self.selected_index = (cur + delta).rem_euclid(total as isize) as usize;
    }
}

pub type BlockSearchFuture = std::pin::Pin<
    Box<dyn std::future::Future<Output = affine_client::ClientResult<Vec<BlockSearchHit>>>>,
>;

pub type BlockSearch = std::rc::Rc<dyn Fn(&str, String) -> BlockSearchFuture>;

#[derive(Clone)]
struct BlockSearchSource(BlockSearch);

impl PartialEq for BlockSearchSource {
    fn eq(&self, other: &Self) -> bool {
        std::rc::Rc::ptr_eq(&self.0, &other.0)
    }
}

impl std::fmt::Debug for BlockSearchSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("BlockSearchSource(..)")
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct BlockQuery {
    generation: u64,
    results_rev: u64,
    scope: Option<Scope>,
    hits: Vec<BlockSearchHit>,
    selection_moved: bool,
}

impl BlockQuery {
    fn reset(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.results_rev = self.results_rev.wrapping_add(1);
        self.scope = None;
        self.hits.clear();
        self.selection_moved = false;
    }
}

impl QuickSearchState {
    #[cfg(test)]
    fn apply_block_hits(
        &mut self,
        store: &DesktopDocStore,
        split: &SplitLayout,
        workspace: &str,
        hits: Vec<BlockSearchHit>,
    ) {
        self.apply_scoped_block_hits(store, split, NavigationScope::local(workspace), hits);
    }

    fn apply_scoped_block_hits(
        &mut self,
        store: &DesktopDocStore,
        split: &SplitLayout,
        scope: NavigationScope<'_>,
        hits: Vec<BlockSearchHit>,
    ) {
        let selected = if self.block_query.selection_moved {
            self.scoped_items(store, split, scope)
                .get(self.selected_index)
                .cloned()
        } else {
            None
        };
        self.block_query.scope = Some(scope.owned());
        self.block_query.hits = hits;
        self.block_query.results_rev = self.block_query.results_rev.wrapping_add(1);
        if self.block_query.selection_moved {
            let items = self.scoped_items(store, split, scope);
            self.selected_index = selected
                .and_then(|selected| items.iter().position(|item| item.same_target(&selected)))
                .unwrap_or_else(|| self.selected_index.min(items.len().saturating_sub(1)));
        }
    }
}

impl DesktopShellView {
    pub(crate) fn block_search_source(&self) -> Option<BlockSearch> {
        self.state
            .quick_search
            .block_source
            .as_ref()
            .map(|source| source.0.clone())
    }

    pub(crate) fn open_search_block(
        &mut self,
        doc_id: &str,
        block_id: &str,
        cx: &mut Context<Self>,
    ) -> bool {
        let workspace = &self.state.store.active_workspace().id;
        let origin = self
            .editor_host
            .workspace_origins
            .get(workspace)
            .cloned()
            .unwrap_or_else(playground::default_block_link_origin);
        if block_id.is_empty() {
            return false;
        }
        let block_ids = vec![block_id.to_owned()];
        let edgeless = self
            .state
            .store
            .get_doc(doc_id)
            .is_some_and(|entry| entry.meta.default_mode == DocMode::Edgeless);
        let target = if edgeless {
            playground::ParsedBlockLink::Edgeless {
                origin,
                workspace_id: workspace.clone(),
                doc_id: doc_id.to_owned(),
                block_ids,
                element_ids: Vec::new(),
            }
        } else {
            playground::ParsedBlockLink::Page {
                link: playground::BlockLink {
                    origin,
                    workspace_id: workspace.clone(),
                    doc_id: doc_id.to_owned(),
                    block_id: block_id.to_owned(),
                },
                block_ids,
            }
        };
        self.open_document_block_link(target, cx)
    }

    pub(crate) fn query_search_blocks(&self, cx: &mut Context<Self>) {
        let qs = &self.state.quick_search;
        let query = qs.query.trim().to_owned();
        if !qs.open || qs.tag_filter_mode || query.is_empty() {
            return;
        }
        let Some(search) = self.block_search_source() else {
            return;
        };
        let scope = self.state.current_scope();
        let generation = qs.block_query.generation;
        let clock = cx.background_executor().clone();
        cx.spawn(async move |view, cx| {
            clock.timer(std::time::Duration::from_millis(100)).await;
            let is_current = |shell: &Self| {
                let qs = &shell.state.quick_search;
                qs.open
                    && qs.block_query.generation == generation
                    && shell.state.navigation_scope().matches(&scope)
                    && shell
                        .block_search_source()
                        .is_some_and(|active| std::rc::Rc::ptr_eq(&active, &search))
            };
            if !view
                .update(cx, |shell, _| is_current(shell))
                .unwrap_or(false)
            {
                return;
            }
            let Ok(hits) = search(&scope.workspace_id, query).await else {
                return;
            };
            let _ = view.update(cx, |shell, cx| {
                if is_current(shell) {
                    let state = &mut shell.state;
                    state.quick_search.apply_scoped_block_hits(
                        &state.store,
                        &state.split,
                        NavigationScope::from(&scope),
                        hits,
                    );
                    cx.notify();
                }
            });
        })
        .detach();
    }
}

impl DesktopAppState {
    pub(crate) fn quick_search_items(&self) -> QuickSearchItems {
        self.quick_search
            .scoped_items(&self.store, &self.split, self.navigation_scope())
    }

    pub(crate) fn open_search_group(&mut self, item: QuickSearchItem, split: bool) {
        let route = match item {
            QuickSearchItem::Collection { collection_id, .. } => {
                DesktopRoute::Collection(collection_id)
            }
            QuickSearchItem::Tag { tag_name, .. } => DesktopRoute::Tag(tag_name),
            _ => return,
        };
        if split {
            let scope = self.current_scope();
            self.split.open_in_split(scope, route, DocViewMode::Page);
        } else {
            self.navigate_active_pane(route);
        }
    }
}

pub(crate) const QUICK_SEARCH_HEIGHT: f32 = 422.0;
const INPUT_HEIGHT: f32 = 66.0;
const RESULT_ROW: f32 = 44.0;
const SECTION_HEADER: f32 = 36.0;
const LIST_PAD: f32 = 8.0;
const RECENT_COUNT: usize = 3;
const MAX_LIST_HEIGHT: f32 = 330.0;

fn modal_top(vh: f32) -> f32 {
    (vh * 0.13).min((vh - INPUT_HEIGHT - 16.0).max(0.0)).round()
}

fn list_height(ends: &[f32], content_height: f32, vw: f32, vh: f32, modal_height: f32) -> f32 {
    let limit = if vw < 640.0 {
        vh - 32.0
    } else {
        vh - modal_top(vh) - 16.0
    };
    let budget = (modal_height.min(limit) - INPUT_HEIGHT - LIST_PAD).clamp(0.0, MAX_LIST_HEIGHT);
    if content_height <= budget {
        content_height
    } else {
        ends.iter()
            .rev()
            .copied()
            .find(|&end| end <= budget)
            .unwrap_or(budget)
    }
}

impl QuickSearchState {
    pub(crate) fn reveal_selection(
        &mut self,
        items: &QuickSearchItems,
        vw: f32,
        vh: f32,
        modal_height: f32,
    ) {
        let ends = items.row_ends();
        let (Some(&bottom), Some(&content_height)) = (ends.get(self.selected_index), ends.last())
        else {
            return;
        };
        let visible = list_height(ends, content_height, vw, vh, modal_height);
        self.scroll_y = self
            .scroll_y
            .min(bottom - RESULT_ROW)
            .max(bottom - visible)
            .clamp(0.0, (content_height - visible).max(0.0));
    }
}

impl DesktopShellView {
    /// Create a document with the query as its title and open it.
    pub(crate) fn submit_search_command(
        &mut self,
        command: QuickCommandId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let query = self.state.quick_search.query.trim();
        let mode = match command {
            QuickCommandId::NewPage => Some(DocMode::Page),
            QuickCommandId::NewEdgeless => Some(DocMode::Edgeless),
            _ => None,
        };
        if let Some(mode) = mode.filter(|_| !query.is_empty()) {
            if self.state.store.is_readonly_sqlite() {
                return;
            }
            let title = query.to_owned();
            self.state.logical_clock_ms += 10;
            let id = self
                .state
                .store
                .create_doc(title, mode, None, self.state.logical_clock_ms);
            if !id.is_empty() {
                self.open_search_result(&id, false, window, cx);
            }
        } else {
            self.run_search_command(command, window, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::split_view::{DesktopRoute, DocViewMode};

    use super::*;

    #[test]
    fn group_results_match_names_rank_prefixes_and_keep_route_keys() {
        let mut store = DesktopDocStore::seed_showcase("2026-12-02");
        assert!(store.rename_collection("col-whiteboards", "Archived Rust Boards"));
        assert!(store.rename_tag("architecture", "Archived Rust Architecture"));
        let mut search = QuickSearchState::default();

        assert!(search.items(&store).iter().all(|item| {
            matches!(
                item,
                QuickSearchItem::Doc { .. }
                    | QuickSearchItem::Command(_)
                    | QuickSearchItem::ShellCommand(_)
            )
        }));

        search.set_query("RuSt");
        let results = search.items(&store);
        let mut groups: Vec<_> = results
            .iter()
            .map(|item| item.group_for_query(true))
            .collect();
        groups.dedup();
        assert_eq!(groups, ["Docs", "Collections", "Tags", "Creation"]);
        let destinations: Vec<_> = results
            .iter()
            .filter_map(|item| match item {
                QuickSearchItem::Collection {
                    collection_id,
                    doc_count,
                    ..
                } => Some((collection_id.as_str(), *doc_count)),
                QuickSearchItem::Tag {
                    tag_name,
                    doc_count,
                } => Some((tag_name.as_str(), *doc_count)),
                _ => None,
            })
            .collect();
        assert_eq!(
            destinations,
            [
                ("col-rust-core", 2),
                ("col-whiteboards", 1),
                ("rust", 2),
                ("architecture", 2)
            ]
        );

        let issue_id = store.create_doc("Issue #123", DocMode::Page, None, 1_764_320_000_000);
        let issue_summary = store
            .get_doc(&issue_id)
            .expect("issue doc")
            .meta
            .summary
            .clone();
        search.set_query("#123");
        let literal_results = search.items(&store);
        assert_eq!(
            literal_results.first(),
            Some(&QuickSearchItem::Doc {
                doc_id: issue_id,
                title: "Issue #123".into(),
                summary: issue_summary,
                recent: false,
            })
        );

        search.set_query("#ARCH");
        let results = search.items(&store);
        assert!(
            !results
                .iter()
                .any(|item| matches!(item, QuickSearchItem::Tag { .. }))
        );

        search.set_query("#");
        let results = search.items(&store);
        assert!(
            !results
                .iter()
                .any(|item| matches!(item, QuickSearchItem::Tag { .. }))
        );

        search.enter_tag_filter_mode();
        let results = search.items(&store);
        let tag_count = results
            .iter()
            .take_while(|item| item.group_for_query(false) == "Tags")
            .count();
        assert_eq!(tag_count, store.views().tags.len());
        assert!(matches!(
            results.get(tag_count),
            Some(QuickSearchItem::Doc { .. })
        ));
        assert!(results.iter().all(|item| matches!(
            item,
            QuickSearchItem::Tag { .. } | QuickSearchItem::Doc { .. }
        )));

        for query in ["ARCH", "#ARCH"] {
            search.set_query(query);
            let results = search.items(&store);
            assert_eq!(
                results.first(),
                Some(&QuickSearchItem::Tag {
                    tag_name: "architecture".into(),
                    doc_count: 2,
                })
            );
            let mut groups: Vec<_> = results
                .iter()
                .map(|item| item.group_for_query(true))
                .collect();
            groups.dedup();
            assert_eq!(groups, ["Tags", "Docs"]);
        }

        search.exit_tag_filter_mode();
        assert!(!search.tag_filter_mode);
        assert!(search.query.is_empty());
    }

    fn recent_titles(store: &DesktopDocStore, split: &SplitLayout) -> Vec<String> {
        QuickSearchState::default()
            .items_with_split(store, split)
            .into_iter()
            .map_while(|item| match item {
                QuickSearchItem::Doc {
                    title,
                    recent: true,
                    ..
                } => Some(title),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn recent_prioritizes_the_restored_pane_visit() {
        let mut store = DesktopDocStore::seed_showcase("2026-12-02");
        let scope = test_scope(&store);
        let routes: Vec<_> = "ABCDEFGHIJKLXYZ"
            .chars()
            .map(|name| {
                DesktopRoute::Doc(store.create_doc(name.to_string(), DocMode::Page, None, 0))
            })
            .collect();
        let mut split = SplitLayout::single(scope.clone(), routes[0].clone(), DocViewMode::Page);
        for route in &routes[1..12] {
            split
                .active_mut()
                .navigate(scope.clone(), route.clone(), None);
        }
        split.open_in_split(scope.clone(), routes[12].clone(), DocViewMode::Page);
        split
            .active_mut()
            .navigate(scope.clone(), routes[13].clone(), None);
        split.focus_pane(0);
        split.active_mut().navigate(scope, routes[14].clone(), None);

        assert_eq!(&recent_titles(&store, &split)[..3], ["Z", "L", "Y"]);
    }

    #[test]
    fn recent_tracks_reopened_tabs_in_visit_order() {
        let mut store = DesktopDocStore::seed_showcase("2026-12-02");
        let scope = test_scope(&store);
        let [board, sync, journal] = ["白板", "同步", "日记"]
            .map(|name| DesktopRoute::Doc(store.create_doc(name, DocMode::Page, None, 0)));
        let mut split = SplitLayout::single(scope.clone(), board.clone(), DocViewMode::Page);
        for route in [&sync, &journal, &board, &sync, &journal, &board, &journal] {
            split
                .active_mut()
                .open_tab(scope.clone(), route.clone(), DocViewMode::Page);
        }

        assert_eq!(split.active().tabs.len(), 3);
        assert_eq!(recent_titles(&store, &split), ["日记", "白板", "同步"]);
    }

    #[test]
    fn recent_includes_background_app_tab_splits() {
        let store = DesktopDocStore::seed_showcase("2026-12-02");
        let scope = test_scope(&store);
        let doc = |id: &str| DesktopRoute::Doc(id.to_owned());
        let mut split = SplitLayout::single(scope.clone(), doc("doc-arch"), DocViewMode::Page);
        split.open_in_split(scope.clone(), doc("doc-sync"), DocViewMode::Page);
        split.focus_pane(0);
        split
            .active_mut()
            .open_tab(scope, doc("doc-board"), DocViewMode::Edgeless);
        split.sync_app_tab();

        assert!(!split.is_split());
        let wanted = ["doc-board", "doc-arch", "doc-sync"]
            .map(|id| store.get_doc(id).unwrap().meta.title.clone());
        assert_eq!(recent_titles(&store, &split), wanted);
    }

    fn test_scope(store: &DesktopDocStore) -> Scope {
        Scope::new(
            affine_store::LOCAL_USER_ID,
            "https://app.affine.pro",
            &store.active_workspace().id,
        )
    }

    #[test]
    fn recent_orders_visits_and_revisits_across_panes() {
        for (left, right, expected, after_back) in [
            (
                &["A", "B", "C", "D", "L"][..],
                ["X", "Y"],
                ["Y", "X", "L"],
                None,
            ),
            (
                &["白板", "架构", "同步"][..],
                ["白板", "日记"],
                ["日记", "白板", "同步"],
                Some(["同步", "白板", "日记"]),
            ),
        ] {
            let mut store = DesktopDocStore::seed_showcase("2026-12-02");
            let mut ids = std::collections::HashMap::new();
            for (index, name) in left.iter().chain(&right).copied().enumerate() {
                ids.entry(name)
                    .or_insert_with(|| store.create_doc(name, DocMode::Page, None, index as i64));
            }
            let scope = Scope::new(
                affine_store::LOCAL_USER_ID,
                "https://app.affine.pro",
                &store.active_workspace().id,
            );
            let route = |name: &str| DesktopRoute::Doc(ids[name].clone());
            let mut split = SplitLayout::single(scope.clone(), route(left[0]), DocViewMode::Page);
            for name in &left[1..] {
                split
                    .active_mut()
                    .navigate(scope.clone(), route(name), None);
            }
            split.open_in_split(scope.clone(), route(right[0]), DocViewMode::Page);
            split.active_mut().navigate(scope, route(right[1]), None);

            assert_eq!(recent_titles(&store, &split), expected);
            if let Some(expected) = after_back {
                assert!(split.active_mut().go_back());
                split.focus_pane(0);
                assert_eq!(recent_titles(&store, &split), expected);
                split.focus_pane(1);
                assert!(split.active_mut().go_forward());
                split.focus_pane(0);
                assert_eq!(recent_titles(&store, &split), ["同步", "日记", "白板"]);
            }
        }
    }

    #[test]
    fn unicode_case_folding_matches_ru_and_fr_toggle_sidebar_commands() {
        let store = DesktopDocStore::seed_showcase("2026-12-06");
        let scope = test_scope(&store);
        let split = SplitLayout::single(
            scope,
            DesktopRoute::Doc("doc-arch".into()),
            DocViewMode::Page,
        );
        let mut qs = QuickSearchState::default();

        for (sidebar_open, lang, queries) in [
            (
                true,
                "ru",
                [
                    "Свернуть левую боковую панель",
                    "СВЕРНУТЬ ЛЕВУЮ БОКОВУЮ ПАНЕЛЬ",
                    "свернуть левую боковую панель",
                ],
            ),
            (
                false,
                "ru",
                [
                    "Развернуть левую боковую панель",
                    "РАЗВЕРНУТЬ ЛЕВУЮ БОКОВУЮ ПАНЕЛЬ",
                    "развернуть левую боковую панель",
                ],
            ),
            (
                true,
                "fr",
                [
                    "Rabattre la barre latérale de gauche",
                    "RABATTRE LA BARRE LATÉRALE DE GAUCHE",
                    "rabattre la barre latérale de gauche",
                ],
            ),
            (
                false,
                "fr",
                [
                    "Agrandir la barre latérale de gauche",
                    "AGRANDIR LA BARRE LATÉRALE DE GAUCHE",
                    "agrandir la barre latérale de gauche",
                ],
            ),
        ] {
            qs.set_sidebar_open(sidebar_open);
            qs.locale = Locale::parse(lang);
            for query in queries {
                qs.set_query(query);
                let items = qs.items_with_split(&store, &split);
                assert!(
                    items.iter().any(|item| matches!(
                        item,
                        QuickSearchItem::Command(QuickCommandId::ToggleSidebar)
                    )),
                    "sidebar_open={sidebar_open} locale={lang} query={query:?} missed ToggleSidebar"
                );
            }
        }
    }

    #[test]
    fn block_hits_use_the_existing_docs_label_in_all_locales() {
        let hit = QuickSearchItem::Block {
            hit: BlockSearchHit {
                doc_id: "doc".into(),
                block_id: "block".into(),
                snippet: Vec::new(),
            },
            title: "Document".into(),
            updated_at_ms: 0,
        };
        for lang in [
            "en", "zh-Hans", "zh-Hant", "ja", "ko", "de", "fr", "es", "pt-BR", "ru", "pl", "uk",
            "it", "ca", "da", "nb-NO", "sv-SE", "ar", "fa", "tr", "hi", "kk", "ur",
        ] {
            let locale = Locale::parse(lang);
            assert_eq!(
                hit.localized_group_for_query(locale, true),
                Key::ShellWorkbenchQsGroupDocs.t(locale),
                "{lang}"
            );
            let create = QuickSearchItem::Command(QuickCommandId::NewPage);
            let creation_group = create.localized_group_for_query(locale, true);
            assert!(!creation_group.is_empty(), "{lang}: empty creation group");
            assert_ne!(
                creation_group,
                Key::ShellWorkbenchQsGroupActions.t(locale),
                "{lang}: creation group must stay distinct from actions"
            );
            assert!(
                !QuickCommandId::ToggleSidebar
                    .label_for_sidebar(locale, true)
                    .is_empty()
                    && !QuickCommandId::ToggleSidebar
                        .label_for_sidebar(locale, false)
                        .is_empty(),
                "{lang}: empty sidebar toggle labels"
            );
            assert_ne!(
                QuickCommandId::ToggleSidebar.label_for_sidebar(locale, true),
                QuickCommandId::ToggleSidebar.label_for_sidebar(locale, false),
                "{lang}: collapse/expand labels must differ"
            );
        }
    }

    #[test]
    fn recent_and_docs_groups_stay_distinct_across_locales() {
        let store = DesktopDocStore::seed_showcase("2026-12-06");
        let scope = test_scope(&store);
        let split = SplitLayout::single(
            scope,
            DesktopRoute::Doc("doc-arch".into()),
            DocViewMode::Page,
        );
        let qs = QuickSearchState::default();
        let items = qs.items_with_split(&store, &split);

        for (lang, expected_recent, expected_docs) in [
            ("en", "Recent", "Docs"),
            ("zh-Hans", "最近", "文档"),
            ("fr", "Récent", "Documents"),
        ] {
            let locale = Locale::parse(lang);
            let mut groups: Vec<&'static str> = items
                .iter()
                .map(|item| item.localized_group_for_query(locale, false))
                .collect();
            groups.dedup();
            assert_eq!(groups[0], expected_recent, "lang={lang}");
            assert_eq!(groups[1], expected_docs, "lang={lang}");
            assert_eq!(
                groups.iter().filter(|&&g| g == expected_docs).count(),
                1,
                "lang={lang} duplicated Docs group header: {groups:?}"
            );
            assert_ne!(expected_recent, expected_docs, "lang={lang}");
        }
    }
}
