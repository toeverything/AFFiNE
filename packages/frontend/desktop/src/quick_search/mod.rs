//! Quick Search results, commands, and keyboard selection.

use std::collections::HashSet;

use affine_client::Scope;
#[cfg(not(target_family = "wasm"))]
use affine_client::search::BlockSearchHit;
use affine_store::directory::DocMode;
use ui::{Bounds, Context, Pixels, Point, Window};

use crate::{
    DesktopAppState, ThemePreference,
    doc_store::{DesktopDocStore, PageWidth, QUICK_SEARCH_DOC_LIMIT},
    i18n::{Locale, WorkbenchStrings, quick_command_label},
    split_view::{DesktopRoute, DocViewMode, SplitLayout},
    workbench::DesktopShellView,
};

mod modal;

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
        quick_command_label(locale, self)
    }

    pub const fn shortcut(self) -> &'static str {
        match self {
            Self::ToggleSidebar => "⌘/",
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

/// One selectable entry in the QuickSearch results list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum QuickSearchItem {
    Doc {
        doc_id: String,
        title: String,
        summary: String,
        is_edgeless: bool,
        is_journal: bool,
        recent: bool,
    },
    #[cfg(not(target_family = "wasm"))]
    Block {
        hit: BlockSearchHit,
        title: String,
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
}

impl QuickSearchItem {
    fn group(&self) -> &'static str {
        match self {
            Self::Doc { recent: true, .. } => "Recent",
            Self::Doc { .. } => "Docs",
            #[cfg(not(target_family = "wasm"))]
            Self::Block { .. } => "Docs",
            Self::Collection { .. } => "Collections",
            Self::Tag { .. } => "Tags",
            Self::Command(_) => "Actions",
        }
    }

    #[cfg(not(target_family = "wasm"))]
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
            _ => false,
        }
    }

    pub(crate) fn localized_group(&self, t: &'static WorkbenchStrings) -> &'static str {
        match self {
            Self::Doc { recent: true, .. } => t.qs_group_recent,
            Self::Doc { .. } => t.qs_group_docs,
            #[cfg(not(target_family = "wasm"))]
            Self::Block { .. } => t.qs_group_docs,
            Self::Collection { .. } => t.qs_group_collections,
            Self::Tag { .. } => t.qs_group_tags,
            Self::Command(_) => t.qs_group_actions,
        }
    }
}

/// Interactive state for the `Cmd/Ctrl+K` QuickSearch modal.
#[derive(Clone, Debug, Default, PartialEq)]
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
    #[cfg(not(target_family = "wasm"))]
    block_query: BlockQuery,
    #[cfg(not(target_family = "wasm"))]
    block_source: Option<BlockSearchSource>,
}

impl QuickSearchState {
    pub fn open(&mut self) {
        #[cfg(not(target_family = "wasm"))]
        self.block_query.reset();
        self.open = true;
        self.query.clear();
        self.tag_filter_mode = false;
        self.last_pointer_pos = None;
        self.text_bounds = None;
        self.selected_index = 0;
        self.scroll_y = 0.0;
    }

    pub fn close(&mut self) {
        #[cfg(not(target_family = "wasm"))]
        self.block_query.reset();
        self.open = false;
        self.query.clear();
        self.tag_filter_mode = false;
        self.last_pointer_pos = None;
        self.text_bounds = None;
        self.selected_index = 0;
        self.scroll_y = 0.0;
    }

    pub fn enter_tag_filter_mode(&mut self) {
        #[cfg(not(target_family = "wasm"))]
        self.block_query.reset();
        self.tag_filter_mode = true;
        self.query.clear();
        self.last_pointer_pos = None;
        self.selected_index = 0;
        self.scroll_y = 0.0;
    }

    pub fn exit_tag_filter_mode(&mut self) {
        #[cfg(not(target_family = "wasm"))]
        self.block_query.reset();
        self.tag_filter_mode = false;
        self.query.clear();
        self.last_pointer_pos = None;
        self.selected_index = 0;
        self.scroll_y = 0.0;
    }

    pub fn set_query(&mut self, query: impl Into<String>) {
        #[cfg(not(target_family = "wasm"))]
        self.block_query.reset();
        self.query = query.into();
        self.selected_index = 0;
        self.scroll_y = 0.0;
    }

    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn clear_block_matches(&mut self) {
        self.block_query.reset();
    }

    #[cfg(not(target_family = "wasm"))]
    pub fn set_block_search_source(&mut self, source: Option<BlockSearch>) {
        self.block_query.reset();
        self.block_source = source.map(BlockSearchSource);
    }

    /// Compute ordered document matches + matching quick commands.
    pub fn items(&self, store: &DesktopDocStore) -> Vec<QuickSearchItem> {
        self.items_with_recent(store, &[], None)
    }

    pub(crate) fn items_with_split(
        &self,
        store: &DesktopDocStore,
        split: &SplitLayout,
    ) -> Vec<QuickSearchItem> {
        let active = split.active();
        let page_width = active
            .active_route()
            .doc_id()
            .filter(|_| active.active_mode() == DocViewMode::Page && !store.is_readonly_sqlite())
            .filter(|id| store.get_doc(id).is_some_and(|entry| !entry.meta.trashed))
            .map(|id| {
                if store.effective_page_full_width(id) {
                    PageWidth::Standard
                } else {
                    PageWidth::Full
                }
            });
        if self.tag_filter_mode || !self.query.trim().is_empty() {
            return self.items_with_recent(store, &[], page_width);
        }

        let scope = workspace_scope(store);
        let active_doc = active.active_route().doc_id().filter(|_| {
            active
                .history
                .current()
                .is_none_or(|entry| entry.scope == scope)
        });
        let mut visits: Vec<_> = split
            .history_entries()
            .filter(|entry| entry.scope == scope)
            .filter_map(|entry| Some((entry.visit_seq(), entry.target.doc_id()?)))
            .collect();
        visits.sort_by_key(|(seq, _)| std::cmp::Reverse(*seq));

        let mut recent = Vec::with_capacity(RECENT_COUNT);
        for id in active_doc
            .into_iter()
            .chain(visits.into_iter().map(|(_, id)| id))
        {
            if !recent.contains(&id) && store.get_doc(id).is_some_and(|entry| !entry.meta.trashed) {
                recent.push(id);
                if recent.len() == RECENT_COUNT {
                    break;
                }
            }
        }
        self.items_with_recent(store, &recent, page_width)
    }

    fn items_with_recent(
        &self,
        store: &DesktopDocStore,
        recent: &[&str],
        page_width: Option<PageWidth>,
    ) -> Vec<QuickSearchItem> {
        let query = self.query.trim();
        let tag_query = self
            .tag_filter_mode
            .then(|| query.strip_prefix('#').unwrap_or(query).trim());
        let (collections, tags) = group_matches(store, query, tag_query);
        let (text_hits, tag_hits) = if let Some(name) = tag_query {
            (
                Vec::new(),
                store.search_tag_docs(name, QUICK_SEARCH_DOC_LIMIT),
            )
        } else {
            let limit = if query.is_empty() {
                16
            } else {
                QUICK_SEARCH_DOC_LIMIT
            };
            (store.search_docs(query, limit), Default::default())
        };
        let visited = recent.iter().map(|&id| (id, &[][..], true));
        let matched = text_hits
            .iter()
            .map(|hit| (hit.doc_id.as_str(), hit.matched_tags.as_slice()))
            .chain(
                tag_hits
                    .iter()
                    .map(|hit| (hit.doc_id.as_str(), hit.matched_tags.as_slice())),
            )
            .filter(|(id, _)| !recent.contains(id))
            .map(|(id, tags)| (id, tags, false));
        let tagged_docs = if tag_query == Some("") {
            let views = store.views();
            let tagged: HashSet<_> = views.tags.iter().flat_map(|tag| &tag.docs).collect();
            views
                .visible
                .iter()
                .filter(|id| tagged.contains(id))
                .take(QUICK_SEARCH_DOC_LIMIT)
                .cloned()
                .collect()
        } else {
            Vec::new()
        };
        let docs = visited
            .chain(matched)
            .chain(tagged_docs.iter().map(|id| (id.as_str(), &[][..], false)))
            .filter_map(|(doc_id, tags, recent)| {
                let entry = store.get_doc(doc_id)?;
                let summary = if tags.is_empty() {
                    entry.meta.summary.clone()
                } else {
                    tags.iter()
                        .map(|name| format!("#{name}"))
                        .collect::<Vec<_>>()
                        .join("  ")
                };
                Some(QuickSearchItem::Doc {
                    doc_id: entry.meta.id.clone(),
                    title: entry.meta.title.clone(),
                    summary,
                    is_edgeless: entry.meta.default_mode == DocMode::Edgeless,
                    is_journal: entry.meta.journal_date.is_some(),
                    recent,
                })
            })
            .take(QUICK_SEARCH_DOC_LIMIT);
        let mut out = Vec::new();
        if tag_query.is_some() {
            out.extend(tags);
            out.extend(docs);
            return out;
        }
        out.extend(docs);
        #[cfg(not(target_family = "wasm"))]
        if self.block_query.workspace == store.active_workspace().id {
            for hit in &self.block_query.hits {
                let Some(entry) = store
                    .get_doc(&hit.doc_id)
                    .filter(|entry| !entry.meta.trashed)
                else {
                    continue;
                };
                let block = || QuickSearchItem::Block {
                    hit: hit.clone(),
                    title: entry.meta.title.clone(),
                };
                let existing = out.iter_mut().find(|item| match item {
                    QuickSearchItem::Doc { doc_id, .. } => doc_id == &hit.doc_id,
                    QuickSearchItem::Block { hit: shown, .. } => shown.doc_id == hit.doc_id,
                    _ => false,
                });
                match existing {
                    None => out.push(block()),
                    Some(item @ QuickSearchItem::Doc { .. })
                        if text_hits.iter().any(|doc| {
                            doc.doc_id == hit.doc_id
                                && doc.title_highlights.is_empty()
                                && doc.matched_tags.is_empty()
                        }) =>
                    {
                        *item = block();
                    }
                    _ => {}
                }
            }
        }
        out.extend(collections);
        out.extend(tags);
        let q = query.to_lowercase();
        for cmd in QuickCommandId::available(self.color_mode, page_width) {
            if !q.is_empty() && matches!(cmd, QuickCommandId::NewPage | QuickCommandId::NewEdgeless)
            {
                continue;
            }
            if q.is_empty()
                || cmd.label().to_lowercase().contains(&q)
                || cmd.localized_label(self.locale).to_lowercase().contains(&q)
            {
                out.push(QuickSearchItem::Command(cmd));
            }
        }
        if !query.is_empty() && !store.is_readonly_sqlite() {
            out.push(QuickSearchItem::Command(QuickCommandId::NewPage));
            out.push(QuickSearchItem::Command(QuickCommandId::NewEdgeless));
        }
        out
    }

    pub fn move_selection(&mut self, delta: isize, total: usize) {
        if total == 0 {
            self.selected_index = 0;
            return;
        }
        #[cfg(not(target_family = "wasm"))]
        {
            self.block_query.selection_moved = true;
        }
        let cur = self.selected_index.min(total - 1) as isize;
        self.selected_index = (cur + delta).rem_euclid(total as isize) as usize;
    }
}

#[cfg(not(target_family = "wasm"))]
pub type BlockSearchFuture = std::pin::Pin<
    Box<dyn std::future::Future<Output = affine_client::ClientResult<Vec<BlockSearchHit>>>>,
>;

#[cfg(not(target_family = "wasm"))]
pub type BlockSearch = std::rc::Rc<dyn Fn(&str, String) -> BlockSearchFuture>;

#[cfg(not(target_family = "wasm"))]
#[derive(Clone)]
struct BlockSearchSource(BlockSearch);

#[cfg(not(target_family = "wasm"))]
impl PartialEq for BlockSearchSource {
    fn eq(&self, other: &Self) -> bool {
        std::rc::Rc::ptr_eq(&self.0, &other.0)
    }
}

#[cfg(not(target_family = "wasm"))]
impl std::fmt::Debug for BlockSearchSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("BlockSearchSource(..)")
    }
}

#[cfg(not(target_family = "wasm"))]
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct BlockQuery {
    generation: u64,
    workspace: String,
    hits: Vec<BlockSearchHit>,
    selection_moved: bool,
}

#[cfg(not(target_family = "wasm"))]
impl BlockQuery {
    fn reset(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.workspace.clear();
        self.hits.clear();
        self.selection_moved = false;
    }
}

#[cfg(not(target_family = "wasm"))]
impl QuickSearchState {
    fn apply_block_hits(
        &mut self,
        store: &DesktopDocStore,
        split: &SplitLayout,
        workspace: &str,
        hits: Vec<BlockSearchHit>,
    ) {
        let selected = if self.block_query.selection_moved {
            self.items_with_split(store, split)
                .into_iter()
                .nth(self.selected_index)
        } else {
            None
        };
        self.block_query.workspace.clear();
        self.block_query.workspace.push_str(workspace);
        self.block_query.hits = hits;
        if self.block_query.selection_moved {
            let items = self.items_with_split(store, split);
            self.selected_index = selected
                .and_then(|selected| items.iter().position(|item| item.same_target(&selected)))
                .unwrap_or_else(|| self.selected_index.min(items.len().saturating_sub(1)));
        }
    }
}

#[cfg(not(target_family = "wasm"))]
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
        let url = playground::BlockLink::document_url(
            &origin,
            workspace,
            doc_id,
            None,
            &[block_id],
            &[] as &[&str],
            false,
        );
        playground::BlockLink::parse(&url)
            .is_some_and(|target| self.open_document_block_link(target, cx))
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
        let workspace = self.state.store.active_workspace().id.clone();
        let generation = qs.block_query.generation;
        let clock = cx.background_executor().clone();
        cx.spawn(async move |view, cx| {
            clock.timer(std::time::Duration::from_millis(100)).await;
            let is_current = |shell: &Self| {
                let qs = &shell.state.quick_search;
                qs.open
                    && qs.block_query.generation == generation
                    && shell.state.store.active_workspace().id == workspace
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
            let Ok(hits) = search(&workspace, query).await else {
                return;
            };
            let _ = view.update(cx, |shell, cx| {
                if is_current(shell) {
                    let state = &mut shell.state;
                    state.quick_search.apply_block_hits(
                        &state.store,
                        &state.split,
                        &workspace,
                        hits,
                    );
                    cx.notify();
                }
            });
        })
        .detach();
    }
}

fn group_matches(
    store: &DesktopDocStore,
    query: &str,
    tag_query: Option<&str>,
) -> (Vec<QuickSearchItem>, Vec<QuickSearchItem>) {
    if tag_query.is_none() && query.is_empty() {
        return (Vec::new(), Vec::new());
    }

    let views = store.views();
    let query = tag_query.unwrap_or(query).to_lowercase();
    let rank = |name: &str| {
        let name = name.to_lowercase();
        name.find(&query).map(|offset| (offset != 0, name))
    };
    let mut collections = Vec::new();
    if tag_query.is_none() {
        collections.extend(
            store
                .collections
                .iter()
                .zip(&views.collection_counts)
                .filter_map(|(collection, &doc_count)| {
                    Some((
                        rank(&collection.name)?,
                        QuickSearchItem::Collection {
                            collection_id: collection.id.clone(),
                            name: collection.name.clone(),
                            doc_count,
                        },
                    ))
                }),
        );
        collections.sort_by(|a, b| a.0.cmp(&b.0));
    }

    let mut tags: Vec<_> = views
        .tags
        .iter()
        .filter_map(|tag| {
            Some((
                rank(&tag.definition.name)?,
                QuickSearchItem::Tag {
                    tag_name: tag.definition.id.clone(),
                    doc_count: tag.docs.len(),
                },
            ))
        })
        .collect();
    tags.sort_by(|a, b| a.0.cmp(&b.0));
    (
        collections.into_iter().map(|(_, item)| item).collect(),
        tags.into_iter().map(|(_, item)| item).collect(),
    )
}

fn workspace_scope(store: &DesktopDocStore) -> Scope {
    Scope::new(
        affine_store::LOCAL_USER_ID,
        "https://app.affine.pro",
        &store.active_workspace().id,
    )
}

impl DesktopAppState {
    pub(crate) fn open_search_group(&mut self, item: QuickSearchItem, split: bool) {
        let route = match item {
            QuickSearchItem::Collection { collection_id, .. } => {
                DesktopRoute::Collection(collection_id)
            }
            QuickSearchItem::Tag { tag_name, .. } => DesktopRoute::Tag(tag_name),
            _ => return,
        };
        if split {
            self.split
                .open_in_split(workspace_scope(&self.store), route, DocViewMode::Page);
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

fn row_ends(items: &[QuickSearchItem]) -> Vec<f32> {
    let mut end = 0.0;
    let mut previous = "";
    items
        .iter()
        .map(|item| {
            let group = item.group();
            if group != previous {
                end += SECTION_HEADER;
                previous = group;
            }
            end += RESULT_ROW;
            end
        })
        .collect()
}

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
        items: &[QuickSearchItem],
        vw: f32,
        vh: f32,
        modal_height: f32,
    ) {
        let ends = row_ends(items);
        let (Some(&bottom), Some(&content_height)) = (ends.get(self.selected_index), ends.last())
        else {
            return;
        };
        let visible = list_height(&ends, content_height, vw, vh, modal_height);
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
                QuickSearchItem::Doc { .. } | QuickSearchItem::Command(_)
            )
        }));

        search.set_query("RuSt");
        let results = search.items(&store);
        let mut groups: Vec<_> = results.iter().map(QuickSearchItem::group).collect();
        groups.dedup();
        assert_eq!(groups, ["Docs", "Collections", "Tags", "Actions"]);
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
                is_edgeless: false,
                is_journal: false,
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
            .take_while(|item| item.group() == "Tags")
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
            let mut groups: Vec<_> = results.iter().map(QuickSearchItem::group).collect();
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

        for (lang, queries) in [
            (
                "ru",
                [
                    "Развернуть/Свернуть боковую панель",
                    "РАЗВЕРНУТЬ/СВЕРНУТЬ БОКОВУЮ ПАНЕЛЬ",
                    "развернуть/свернуть боковую панель",
                ],
            ),
            (
                "fr",
                [
                    "Agrandir/Rabattre la barre latérale",
                    "AGRANDIR/RABATTRE LA BARRE LATÉRALE",
                    "agrandir/rabattre la barre latérale",
                ],
            ),
        ] {
            qs.locale = crate::i18n::Locale::parse(lang);
            for query in queries {
                qs.set_query(query);
                let items = qs.items_with_split(&store, &split);
                assert!(
                    items.iter().any(|item| matches!(
                        item,
                        QuickSearchItem::Command(QuickCommandId::ToggleSidebar)
                    )),
                    "locale={lang} query={query:?} missed ToggleSidebar"
                );
            }
        }
    }

    #[cfg(not(target_family = "wasm"))]
    #[test]
    fn block_hits_use_the_existing_docs_label_in_all_locales() {
        let hit = QuickSearchItem::Block {
            hit: BlockSearchHit {
                doc_id: "doc".into(),
                block_id: "block".into(),
                snippet: Vec::new(),
            },
            title: "Document".into(),
        };
        for lang in [
            "en", "zh-Hans", "zh-Hant", "ja", "ko", "de", "fr", "es", "pt-BR", "ru", "pl", "uk",
            "it", "ca", "da", "nb-NO", "sv-SE", "ar", "fa", "tr", "hi", "kk", "ur",
        ] {
            let strings = crate::i18n::workbench(lang);
            assert_eq!(
                hit.localized_group(strings),
                strings.qs_group_docs,
                "{lang}"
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
            let t = crate::i18n::workbench(lang);
            let mut groups: Vec<&'static str> =
                items.iter().map(|item| item.localized_group(t)).collect();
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
