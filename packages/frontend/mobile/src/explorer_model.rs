//! Ordered Explorer rows and their viewport geometry, shared by the Explorer view and the
//! accessibility tree so both mount the same visible window of the same sequence.

use std::{
    collections::{BTreeSet, HashMap, HashSet},
    sync::{Arc, OnceLock},
};

use affine_client::{
    FolderForestState, NavTarget,
    domain::{CompiledCollection, DocFacts},
};
use affine_i18n::Key;
use ui::SharedString;
use ui_kit::{VirtualList, VirtualWindow};

use crate::{
    Locale,
    state::{MobileAppState, MobileCollection, WorkspaceData, cached},
};

/// Height of the app tab bar below the Explorer scroll viewport.
const APP_TAB_BAR_H: f32 = 64.0;
/// Height of a drill-down header with its back button.
pub(crate) const DRILLDOWN_HEADER_H: f32 = 56.0;
/// Content offset of the first row of a drill-down list (`16` padding + `1` card border).
pub(crate) const LIST_TOP: f32 = 17.0;
/// Row height of a drill-down list.
pub(crate) const LIST_ROW_H: f32 = 46.0;
/// Rows mounted beyond each viewport edge.
pub(crate) const OVERSCAN_PX: f32 = 2.0 * LIST_ROW_H;

/// What activating an Explorer row does.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum RowAction {
    Folder(SharedString),
    Doc(SharedString),
    Navigate(NavTarget),
}

/// One Explorer row with its stable accessibility, snapshot, and action fields.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ExplorerRow {
    pub id: SharedString,
    pub label: SharedString,
    pub depth: usize,
    pub count: usize,
    pub action: RowAction,
}

/// Ordered rows of the current Explorer target.
#[derive(Debug, Default)]
pub(crate) struct ExplorerModel {
    /// `true` for the `All Docs` root (folders card, organize card, and documents card).
    pub is_root: bool,
    pub title: String,
    pub parent_target: Option<NavTarget>,
    pub back_label: String,
    /// Root folder tree rows in pre-order with collapsed subtrees skipped.
    pub folders: Vec<ExplorerRow>,
    /// Root documents, or the rows of a drill-down list.
    pub rows: Vec<ExplorerRow>,
    pub trash_count: usize,
    pub tabs: bool,
    pub cards: [Vec<CardPlacement>; 2],
}

pub(crate) const EXPLORER_CARD_GAP: f32 = 10.0;
/// Height of the `AllDocsHeader` tab bar, the only header of the tab lists.
pub(crate) const EXPLORER_TABS_H: f32 = 44.0;
/// Gap between two tabs of the `AllDocsHeader`.
pub(crate) const EXPLORER_TAB_GAP: f32 = 20.0;

/// Card-only strings materialized lazily when a card enters the visible window.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct CardRenderMeta {
    pub card_menu_id: SharedString,
    pub updated_label: Option<SharedString>,
    pub body_preview: SharedString,
}

#[derive(Debug)]
pub(crate) struct CardPlacement {
    pub index: usize,
    pub top: f32,
    pub height: f32,
    pub preview_lines: usize,
    pub meta: OnceLock<CardRenderMeta>,
}

pub(crate) struct ExplorerKey {
    target: NavTarget,
    workspace_id: String,
    locale: Locale,
    utc_offset_minutes: i32,
    docs_rev: u64,
    navigation_rev: u64,
    folders_resolved: bool,
    folder_revision: u64,
    collapsed: BTreeSet<String>,
    collections: Vec<MobileCollection>,
    tags: Vec<(String, String)>,
}

impl ExplorerKey {
    fn matches(&self, state: &MobileAppState, target: &NavTarget) -> bool {
        let ws = state.active_workspace();
        self.docs_rev == ws.docs_revision()
            && self.navigation_rev == ws.navigation_revision
            && self.folder_revision == ws.folder_revision
            && self.folders_resolved == ws.folders_resolved
            && self.locale == state.locale()
            && self.utc_offset_minutes == state.utc_offset_minutes
            && self.target == *target
            && self.workspace_id == ws.scope.workspace_id
            && self.collapsed == ws.collapsed_folders
            && self.collections == ws.collections
            && self.tags == ws.tags
    }
}

/// Current Explorer target of the active workspace (`All Docs` when history is empty).
pub(crate) fn current_target(state: &MobileAppState) -> &NavTarget {
    state
        .active_workspace()
        .history
        .current()
        .map_or(&NavTarget::AllDocs, |e| &e.target)
}

/// Cached ordered rows of the current Explorer target; rebuilt only when an input changes.
pub(crate) fn explorer_model(state: &mut MobileAppState) -> Arc<ExplorerModel> {
    {
        let state = &*state;
        let target = current_target(state);
        let slot = state.active_workspace().derived.explorer.lock();
        let slot = slot.unwrap_or_else(|e| e.into_inner());
        if let Some((key, model)) = slot.as_ref()
            && key.matches(state, target)
        {
            return Arc::clone(model);
        }
    }
    let forest = state.forest_state();
    let state = &*state;
    let ws = state.active_workspace();
    let target = current_target(state);
    cached(
        &ws.derived.explorer,
        ws.derived.explorer_builds(),
        |key| key.matches(state, target),
        || {
            let key = ExplorerKey {
                target: target.clone(),
                workspace_id: ws.scope.workspace_id.clone(),
                locale: state.locale(),
                utc_offset_minutes: state.utc_offset_minutes,
                docs_rev: ws.docs_revision(),
                navigation_rev: ws.navigation_revision,
                folders_resolved: ws.folders_resolved,
                folder_revision: ws.folder_revision,
                collapsed: ws.collapsed_folders.clone(),
                collections: ws.collections.clone(),
                tags: ws.tags.clone(),
            };
            (key, build_model(state, target, &forest))
        },
    )
}

fn doc_row(ws: &WorkspaceData, doc: &crate::state::MobileDocRecord, locale: Locale) -> ExplorerRow {
    let ws_id = ws.scope.workspace_id.as_str();
    let id = SharedString::from(format!(
        "mobile.explorer.doc.{}:{ws_id}{}",
        ws_id.len(),
        doc.id
    ));
    let label = SharedString::from(doc.display_title(locale));
    ExplorerRow {
        id,
        label,
        depth: 0,
        count: 0,
        action: RowAction::Doc(SharedString::from(doc.id.as_str())),
    }
}

fn folder_row(id: &str, name: &str, depth: usize) -> ExplorerRow {
    ExplorerRow {
        id: SharedString::from(format!("mobile.explorer.folder.{id}")),
        label: SharedString::from(name),
        depth,
        count: 0,
        action: RowAction::Folder(SharedString::from(id)),
    }
}

fn collection_matcher<'a>(
    ws: &'a WorkspaceData,
    col: &'a MobileCollection,
) -> Option<(HashSet<&'a str>, Option<CompiledCollection<'a>>)> {
    let saved_rules = ws
        .collection_rules
        .get(&col.id)
        .map_or(&[][..], Vec::as_slice);
    if saved_rules.is_empty() && col.doc_ids.is_empty() {
        return None;
    }
    let allow_ids: HashSet<&str> = col.doc_ids.iter().map(String::as_str).collect();
    let compiled = (!saved_rules.is_empty()).then(|| CompiledCollection::new(saved_rules));
    Some((allow_ids, compiled))
}

fn collection_facts<'a>(
    d: &'a crate::state::MobileDocRecord,
    ws: &'a crate::state::WorkspaceData,
) -> DocFacts<'a> {
    DocFacts {
        id: &d.id,
        title: &d.title,
        tags: &d.tags,
        mode: match d.primary_mode {
            crate::state::DocMode::Page => "page",
            crate::state::DocMode::Edgeless => "edgeless",
        },
        page_width: ws.doc_page_widths.get(&d.id).map(String::as_str),
        favorite: d.is_favorite,
        journal: d.journal_date.is_some(),
        trashed: d.trashed,
        created: ws
            .doc_created_ms
            .get(&d.id)
            .copied()
            .and_then(crate::state::stored_doc_time),
        updated: crate::state::stored_doc_time(d.updated_at_ms),
    }
}

fn build_model(
    state: &MobileAppState,
    target: &NavTarget,
    forest: &FolderForestState,
) -> ExplorerModel {
    let locale = state.locale();
    let ws = state.active_workspace();
    let docs = ws.docs();
    let drilldown = |title: String, parent: NavTarget, back: &str, rows| ExplorerModel {
        title,
        parent_target: Some(parent),
        back_label: back.to_string(),
        rows,
        ..ExplorerModel::default()
    };
    let doc_rows = |keep: &dyn Fn(&crate::state::MobileDocRecord) -> bool| -> Vec<ExplorerRow> {
        docs.iter()
            .filter(|d| keep(d))
            .map(|d| doc_row(ws, d, locale))
            .collect()
    };
    let collection_doc_count = |col: &MobileCollection| -> usize {
        let Some((allow_ids, compiled)) = collection_matcher(ws, col) else {
            return 0;
        };
        let mut scratch = String::new();
        docs.iter()
            .filter(|doc| {
                !doc.trashed
                    && (allow_ids.contains(doc.id.as_str())
                        || compiled
                            .as_ref()
                            .is_some_and(|c| c.matches(&collection_facts(doc, ws), &mut scratch)))
            })
            .count()
    };
    let mut model = match target {
        NavTarget::Folder(folder_id) => {
            let FolderForestState::Ready(forest) = forest else {
                return drilldown(
                    folder_id.clone(),
                    NavTarget::AllDocs,
                    Key::MobileShellTabExplorer.t(locale),
                    Vec::new(),
                );
            };
            let chain = forest.folder_chain(folder_id).unwrap_or(&[]);
            let title = chain
                .last()
                .map_or_else(|| folder_id.clone(), |s| s.name.clone());
            let (parent, back) = match chain {
                [.., parent, _] => (NavTarget::Folder(parent.folder_id.clone()), &*parent.name),
                _ => (NavTarget::AllDocs, Key::MobileShellTabExplorer.t(locale)),
            };
            let mut rows: Vec<ExplorerRow> = forest
                .child_folders(Some(folder_id))
                .into_iter()
                .map(|f| folder_row(&f.id, &f.data, 0))
                .collect();
            rows.extend(
                forest
                    .doc_links_in_folder(folder_id)
                    .into_iter()
                    .filter_map(|p| ws.doc(&p.doc_id).filter(|d| !d.trashed))
                    .map(|d| doc_row(ws, d, locale)),
            );
            drilldown(title, parent, back, rows)
        }
        NavTarget::Collection(col_id) if col_id.is_empty() => {
            let rows = ws
                .collections
                .iter()
                .map(|col| ExplorerRow {
                    id: SharedString::from(format!("mobile.explorer.collection.{}", col.id)),
                    label: SharedString::from(col.name.as_str()),
                    depth: 0,
                    count: collection_doc_count(col),
                    action: RowAction::Navigate(NavTarget::Collection(col.id.clone())),
                })
                .collect();
            drilldown(
                Key::MobileShellCollections.t(locale).to_string(),
                NavTarget::AllDocs,
                Key::MobileShellTabExplorer.t(locale),
                rows,
            )
        }
        NavTarget::Collection(col_id) => {
            let col = ws.collections.iter().find(|c| c.id == *col_id);
            let rows = col.map_or_else(Vec::new, |c| {
                let Some((allow_ids, compiled)) = collection_matcher(ws, c) else {
                    return Vec::new();
                };
                let mut scratch = String::new();
                docs.iter()
                    .filter(|doc| {
                        !doc.trashed
                            && (allow_ids.contains(doc.id.as_str())
                                || compiled.as_ref().is_some_and(|comp| {
                                    comp.matches(&collection_facts(doc, ws), &mut scratch)
                                }))
                    })
                    .map(|doc| doc_row(ws, doc, locale))
                    .collect()
            });
            drilldown(
                col.map_or_else(
                    || Key::MobileShellCollections.t(locale).to_string(),
                    |c| c.name.clone(),
                ),
                NavTarget::Collection(String::new()),
                Key::MobileShellCollections.t(locale),
                rows,
            )
        }
        NavTarget::Tag(tag_id) if tag_id.is_empty() => {
            let mut tag_counts: HashMap<&str, usize> = HashMap::with_capacity(ws.tags.len());
            for d in docs.iter().filter(|d| !d.trashed) {
                for (i, tag) in d.tags.iter().enumerate() {
                    if !d.tags[..i].contains(tag) {
                        *tag_counts.entry(tag.as_str()).or_insert(0) += 1;
                    }
                }
            }
            let rows = ws
                .tags
                .iter()
                .map(|(id, name)| ExplorerRow {
                    id: SharedString::from(format!("mobile.explorer.tag.{id}")),
                    label: SharedString::from(name.as_str()),
                    depth: 0,
                    count: tag_counts.get(id.as_str()).copied().unwrap_or(0),
                    action: RowAction::Navigate(NavTarget::Tag(id.clone())),
                })
                .collect();
            drilldown(
                Key::MobileShellTags.t(locale).to_string(),
                NavTarget::AllDocs,
                Key::MobileShellTabExplorer.t(locale),
                rows,
            )
        }
        NavTarget::Tag(tag_id) => {
            let title = ws
                .tags
                .iter()
                .find(|(id, _)| id == tag_id)
                .map_or_else(|| tag_id.clone(), |(_, name)| name.clone());
            let rows = doc_rows(&|d| !d.trashed && d.tags.contains(tag_id));
            drilldown(
                title,
                NavTarget::Tag(String::new()),
                Key::MobileShellTags.t(locale),
                rows,
            )
        }
        NavTarget::Trash => drilldown(
            Key::MobileShellTrash.t(locale).to_string(),
            NavTarget::AllDocs,
            Key::MobileShellTabExplorer.t(locale),
            doc_rows(&|d| d.trashed),
        ),
        _ => {
            let mut folders = Vec::new();
            if let FolderForestState::Ready(forest) = forest {
                let mut skip_above_depth: Option<usize> = None;
                for (f, depth) in forest.dfs_folders() {
                    if let Some(d) = skip_above_depth {
                        if depth > d {
                            continue;
                        }
                        skip_above_depth = None;
                    }
                    folders.push(folder_row(&f.id, &f.data, depth));
                    if ws.collapsed_folders.contains(&f.id) {
                        skip_above_depth = Some(depth);
                    }
                }
            }
            let mut sorted: Vec<_> = docs
                .iter()
                .filter(|doc| {
                    !doc.trashed && (doc.journal_date.is_none() || !doc.body_preview.is_empty())
                })
                .collect();
            sorted.sort_by_key(|doc| {
                (
                    std::cmp::Reverse(crate::state::stored_doc_time(doc.updated_at_ms)),
                    &doc.id,
                )
            });
            let valid_tags: HashSet<&str> = ws.tags.iter().map(|(tag, _)| tag.as_str()).collect();
            let mut rows = Vec::with_capacity(sorted.len());
            let mut cards = [Vec::new(), Vec::new()];
            let mut bottoms = [0.0_f32; 2];
            for (index, doc) in sorted.into_iter().enumerate() {
                rows.push(doc_row(ws, doc, locale));
                let col = usize::from(bottoms[1] < bottoms[0]);
                let preview_lines = doc.body_preview.chars().count().div_ceil(24).clamp(1, 4);
                let has_tags = !valid_tags.is_empty()
                    && doc.tags.iter().any(|id| valid_tags.contains(id.as_str()));
                // The tag pills need more room than the timestamp and preview text.
                let height = 108.0 + preview_lines as f32 * 18.0 + if has_tags { 4.0 } else { 0.0 };
                cards[col].push(CardPlacement {
                    index,
                    top: bottoms[col],
                    height,
                    preview_lines,
                    meta: OnceLock::new(),
                });
                bottoms[col] += height + EXPLORER_CARD_GAP;
            }
            ExplorerModel {
                is_root: true,
                folders,
                rows,
                trash_count: docs.iter().filter(|d| d.trashed).count(),
                cards,
                ..ExplorerModel::default()
            }
        }
    };
    model.tabs = match target {
        NavTarget::Collection(id) | NavTarget::Tag(id) => id.is_empty(),
        _ => model.is_root,
    };
    model
}

/// Height of the Explorer scroll viewport for the content height `effective_h`.
pub(crate) fn explorer_avail_h(effective_h: f32) -> f32 {
    (effective_h - APP_TAB_BAR_H).max(44.0)
}

/// Content geometry of the `All Docs` root for `effective_h` and its row counts.
#[derive(Clone, Copy, Debug)]
pub(crate) struct RootGeometry {
    pub compact: bool,
    pub row_h: f32,
    pub pad: f32,
    pub gap: f32,
    pub heading_h: f32,
    pub folder_top: f32,
    pub org_top: f32,
    pub docs_top: f32,
    pub content_h: f32,
}

impl RootGeometry {
    pub(crate) fn new(effective_h: f32, folder_count: usize, docs_h: f32) -> Self {
        let compact = effective_h < 460.0;
        let tight_portrait = !compact && effective_h < 620.0;
        let row_h = if compact || tight_portrait {
            44.0
        } else {
            46.0
        };
        let pad = if compact || tight_portrait {
            10.0
        } else {
            16.0
        };
        let gap = if tight_portrait { 8.0 } else { 12.0 };
        let heading_h = 16.0;
        let folder_h = (folder_count as f32) * row_h + 2.0;
        let org_h = row_h + 2.0;
        let (folder_top, org_top, docs_top) = if compact {
            (pad + 1.0, pad + 1.0, pad)
        } else {
            (
                pad + heading_h + gap + 1.0,
                pad + heading_h + gap + folder_h + gap + 1.0,
                pad + heading_h + gap + folder_h + gap + org_h + gap + heading_h + gap,
            )
        };
        let content_h = if compact {
            pad * 2.0 + folder_h.max(org_h).max(docs_h)
        } else if docs_h == 0.0 {
            pad * 2.0 + heading_h + gap + folder_h + gap + org_h
        } else {
            pad * 2.0 + heading_h + gap + folder_h + gap + org_h + gap + heading_h + gap + docs_h
        };
        Self {
            compact,
            row_h,
            pad,
            gap,
            heading_h,
            folder_top,
            org_top,
            docs_top,
            content_h,
        }
    }
}

impl ExplorerModel {
    pub(crate) fn cards_height(&self) -> f32 {
        self.cards
            .iter()
            .filter_map(|col| col.last())
            .map(|card| card.top + card.height)
            .fold(0.0, f32::max)
    }

    pub(crate) fn cards_in_view(
        &self,
        start: f32,
        height: f32,
        overscan: f32,
    ) -> impl Iterator<Item = (usize, &CardPlacement)> {
        self.cards
            .iter()
            .enumerate()
            .flat_map(move |(column, cards)| {
                let first = cards.partition_point(|card| card.top + card.height < start - overscan);
                cards[first..]
                    .iter()
                    .take_while(move |card| card.top < start + height + overscan)
                    .map(move |card| (column, card))
            })
    }

    /// Height of the header above the scroll viewport: the tab bar of a tab list, else the
    /// drill-down header.
    pub(crate) fn header_h(&self) -> f32 {
        if self.tabs {
            EXPLORER_TABS_H
        } else {
            DRILLDOWN_HEADER_H
        }
    }

    /// Content height of the current target inside the scroll viewport.
    pub(crate) fn content_h(&self, effective_h: f32) -> f32 {
        if self.is_root {
            RootGeometry::new(effective_h, self.folders.len(), self.cards_height()).content_h
        } else {
            32.0 + (self.rows.len() as f32) * LIST_ROW_H + 2.0
        }
    }

    /// `(avail_h, max_scroll)` of the Explorer scroll viewport.
    pub(crate) fn scroll_metrics(&self, effective_h: f32) -> (f32, f32) {
        let avail_h = explorer_avail_h(effective_h - self.header_h());
        (avail_h, (self.content_h(effective_h) - avail_h).max(0.0))
    }
}

/// Rows of a `count`-row list starting at content offset `list_top` that intersect the scroll
/// viewport `[scroll_y, scroll_y + avail_h)`, with `OVERSCAN_PX` on each side.
pub(crate) fn row_window(
    count: usize,
    row_h: f32,
    list_top: f32,
    scroll_y: f32,
    avail_h: f32,
) -> VirtualWindow {
    row_window_overscan(count, row_h, list_top, scroll_y, avail_h, OVERSCAN_PX)
}

/// Rows of a `count`-row list starting at content offset `list_top` that intersect the scroll
/// viewport `[scroll_y, scroll_y + avail_h)`, with `overscan_px` on each side.
pub(crate) fn row_window_overscan(
    count: usize,
    row_h: f32,
    list_top: f32,
    scroll_y: f32,
    avail_h: f32,
    overscan_px: f32,
) -> VirtualWindow {
    let list = VirtualList::fixed(count, row_h);
    let total = list.total_height();
    let top = (scroll_y - list_top).max(0.0);
    let bottom = (scroll_y - list_top + avail_h).min(total);
    if bottom <= top {
        let before = scroll_y - list_top + avail_h <= 0.0;
        return VirtualWindow {
            visible_range: if before { 0..0 } else { count..count },
            leading_spacer: if before { 0.0 } else { total },
            trailing_spacer: if before { total } else { 0.0 },
            total_height: total,
        };
    }
    list.window(bottom - top, top, overscan_px)
}

/// Whether a row at content offset `top` with height `h` lies completely inside the viewport.
pub(crate) fn fully_visible(top: f32, h: f32, scroll_y: f32, avail_h: f32) -> bool {
    let vis_top = top - scroll_y;
    vis_top >= -1.0 && vis_top + h <= avail_h + 1.0
}

#[cfg(test)]
mod tests {
    use super::{DRILLDOWN_HEADER_H, explorer_avail_h, row_window};

    #[test]
    fn row_window_mounts_only_viewport_rows_with_exact_spacers() {
        // (count, list_top, scroll_y, expected range)
        let cases = [
            (1_000usize, 17.0_f32, 0.0_f32, 0..18),
            (1_000, 17.0, 23_000.0, 497..518),
            (1_000, 17.0, 45_350.0, 983..1_000),
            (5, 17.0, 0.0, 0..5),
            (1_000, 2_000.0, 0.0, 0..0),
            (0, 17.0, 0.0, 0..0),
        ];
        let avail_h = explorer_avail_h(844.0 - DRILLDOWN_HEADER_H);
        for (count, top, scroll, expected) in cases {
            let w = row_window(count, 46.0, top, scroll, avail_h);
            assert_eq!(w.visible_range, expected, "{count} rows at {scroll}");
            let mounted = w.visible_range.len() as f32 * 46.0;
            assert_eq!(
                w.leading_spacer + mounted + w.trailing_spacer,
                count as f32 * 46.0
            );
        }
    }
}

#[cfg(test)]
mod collection_tests {
    use affine_client::{DirectKind, Origin, domain::CollectionRule};
    use ui::{Application, HeadlessPlatform, prelude::*};
    use ui_tokens::ThemeMode;

    use super::*;
    use crate::{MobileTab, register_mobile_fonts, views::MobileShellView};

    #[test]
    fn collection_counts_and_rows_apply_saved_rules_and_explicit_members() {
        let mut state = crate::seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
        state.active_workspace_mut().set_collection_rules(
            "col-core",
            vec![CollectionRule::TitleContains("offline".into())],
        );
        state.navigate_target(
            NavTarget::Collection(String::new()),
            Origin::Direct(DirectKind::AllDocs),
        );
        let model = explorer_model(&mut state);
        let count = model
            .rows
            .iter()
            .find(|row| row.id == "mobile.explorer.collection.col-core")
            .unwrap()
            .count;
        state.navigate_target(
            NavTarget::Collection("col-core".into()),
            Origin::Direct(DirectKind::AllDocs),
        );
        let docs: Vec<_> = explorer_model(&mut state)
            .rows
            .iter()
            .map(|row| row.action.clone())
            .collect();
        assert_eq!(
            docs,
            [
                RowAction::Doc("doc-arch".into()),
                RowAction::Doc("doc-sync".into())
            ]
        );
        assert_eq!(count, docs.len());

        // Explicit doc_ids that were trashed must be excluded from both count and rows.
        state
            .active_workspace_mut()
            .doc_mut("doc-arch")
            .unwrap()
            .trashed = true;
        state.navigate_target(
            NavTarget::Collection(String::new()),
            Origin::Direct(DirectKind::AllDocs),
        );
        let trashed_count = explorer_model(&mut state)
            .rows
            .iter()
            .find(|row| row.id == "mobile.explorer.collection.col-core")
            .unwrap()
            .count;
        state.navigate_target(
            NavTarget::Collection("col-core".into()),
            Origin::Direct(DirectKind::AllDocs),
        );
        let active_docs = explorer_model(&mut state).rows.len();
        assert_eq!(trashed_count, 1);
        assert_eq!(active_docs, 1);
    }

    #[test]
    fn scoped_doc_id_and_tag_dedup_counts_match_exact_semantics() {
        let mut state = crate::seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
        let ws_id = state.active_workspace_id().to_string();
        for row in &explorer_model(&mut state).rows {
            if let RowAction::Doc(doc_id) = &row.action {
                assert_eq!(
                    row.id.as_ref(),
                    format!(
                        "mobile.explorer.doc.{}",
                        crate::encode_scoped_doc_target(&ws_id, doc_id)
                    )
                );
            }
        }
        {
            let ws = state.active_workspace_mut();
            ws.tags = vec![("t-dup".into(), "Dup".into())];
            if let Some(doc) = ws.doc_mut("doc-arch") {
                doc.tags = vec!["t-dup".into(), "t-dup".into()];
            }
            if let Some(doc) = ws.doc_mut("doc-sync") {
                doc.tags = vec!["t-dup".into()];
                doc.trashed = true;
            }
        }
        state.navigate_target(
            NavTarget::Tag(String::new()),
            Origin::Direct(DirectKind::AllDocs),
        );
        let model = explorer_model(&mut state);
        let count = model
            .rows
            .iter()
            .find(|row| row.id == "mobile.explorer.tag.t-dup")
            .unwrap()
            .count;
        assert_eq!(count, 1);
    }

    #[test]
    fn offscreen_card_meta_remains_lazy_until_rendered_in_viewport() {
        let mut state = crate::seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
        {
            let ws = state.active_workspace_mut();
            for idx in 0..40 {
                let mut doc = ws.docs()[0].clone();
                doc.id = format!("doc-lazy-{idx:03}");
                doc.title = format!("Lazy Card {idx:03}");
                doc.body_preview = format!("Preview {idx:03}");
                doc.updated_at_ms = 1_764_000_000_000 - (idx as i64) * 1_000;
                ws.docs_mut().push(doc);
            }
        }
        state.switch_tab(MobileTab::Explorer, 0.0);
        let model = explorer_model(&mut state);
        assert!(
            model
                .cards
                .iter()
                .flatten()
                .all(|card| card.meta.get().is_none())
        );

        let platform = HeadlessPlatform::new(390, 844, 1.0);
        let app = Application::with_platform(platform.clone()).run_embedded(move |cx| {
            register_mobile_fonts(cx).unwrap();
            let _ = cx
                .open_window(ui::WindowOptions::default(), |_, cx| {
                    cx.new(|cx| MobileShellView::new(state, cx))
                })
                .unwrap();
        });
        platform.windows()[0].request_frame();
        platform.run_until_parked();
        drop(app);

        let all_cards: Vec<_> = model.cards.iter().flatten().collect();
        let initialized: Vec<_> = all_cards
            .iter()
            .filter(|c| c.meta.get().is_some())
            .collect();
        let uninitialized = all_cards.iter().filter(|c| c.meta.get().is_none()).count();
        assert!(!initialized.is_empty());
        assert!(uninitialized > 0);
        for card in initialized {
            let meta = card.meta.get().unwrap();
            let row = &model.rows[card.index];
            assert_eq!(
                meta.card_menu_id.as_ref(),
                format!("mobile.explorer.card_menu.{}", row.id)
            );
        }
    }
}
