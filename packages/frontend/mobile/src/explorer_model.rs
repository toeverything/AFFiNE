//! Ordered Explorer rows and their viewport geometry, shared by the Explorer view and the
//! accessibility tree so both mount the same visible window of the same sequence.

use std::{collections::BTreeSet, sync::Arc};

use affine_client::{FolderForestState, NavTarget};
use ui_kit::{VirtualList, VirtualWindow};

use crate::{
    state::{MobileAppState, MobileCollection, cached},
    strings::MobileLocale,
};

/// Header (`56`) plus tab bar (`64`) heights around the Explorer scroll viewport.
const CHROME_H: f32 = 56.0 + 64.0;
/// Content offset of the first row of a drill-down list (`16` padding + `1` card border).
pub(crate) const LIST_TOP: f32 = 17.0;
/// Row height of a drill-down list.
pub(crate) const LIST_ROW_H: f32 = 46.0;
/// Rows mounted beyond each viewport edge.
pub(crate) const OVERSCAN_PX: f32 = 2.0 * LIST_ROW_H;

/// What activating an Explorer row does.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum RowAction {
    Folder(String),
    Doc(String),
    Navigate(NavTarget),
}

/// One Explorer row with its stable accessibility and snapshot ID.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ExplorerRow {
    pub id: String,
    pub label: String,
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
}

pub(crate) struct ExplorerKey {
    target: NavTarget,
    workspace_id: String,
    locale: MobileLocale,
    docs_rev: u64,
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
            && self.folder_revision == ws.folder_revision
            && self.folders_resolved == ws.folders_resolved
            && self.locale == state.locale()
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
                docs_rev: ws.docs_revision(),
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

fn doc_row(ws_id: &str, doc: &crate::state::MobileDocRecord, locale: MobileLocale) -> ExplorerRow {
    ExplorerRow {
        id: format!(
            "mobile.explorer.doc.{}",
            crate::encode_scoped_doc_target(ws_id, &doc.id)
        ),
        label: doc.display_title(locale),
        depth: 0,
        count: 0,
        action: RowAction::Doc(doc.id.clone()),
    }
}

fn folder_row(id: &str, name: &str, depth: usize) -> ExplorerRow {
    ExplorerRow {
        id: format!("mobile.explorer.folder.{id}"),
        label: name.to_string(),
        depth,
        count: 0,
        action: RowAction::Folder(id.to_string()),
    }
}

fn build_model(
    state: &MobileAppState,
    target: &NavTarget,
    forest: &FolderForestState,
) -> ExplorerModel {
    let locale = state.locale();
    let strings = locale.strings();
    let ws = state.active_workspace();
    let ws_id = ws.scope.workspace_id.as_str();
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
            .map(|d| doc_row(ws_id, d, locale))
            .collect()
    };
    match target {
        NavTarget::Folder(folder_id) => {
            let FolderForestState::Ready(forest) = forest else {
                return drilldown(
                    folder_id.clone(),
                    NavTarget::AllDocs,
                    strings.tab_explorer,
                    Vec::new(),
                );
            };
            let chain = forest.folder_chain(folder_id).unwrap_or(&[]);
            let title = chain
                .last()
                .map_or_else(|| folder_id.clone(), |s| s.name.clone());
            let (parent, back) = match chain {
                [.., parent, _] => (NavTarget::Folder(parent.folder_id.clone()), &*parent.name),
                _ => (NavTarget::AllDocs, strings.tab_explorer),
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
                    .map(|d| doc_row(ws_id, d, locale)),
            );
            drilldown(title, parent, back, rows)
        }
        NavTarget::Collection(col_id) if col_id.is_empty() => {
            let rows = ws
                .collections
                .iter()
                .map(|col| ExplorerRow {
                    id: format!("mobile.explorer.collection.{}", col.id),
                    label: col.name.clone(),
                    depth: 0,
                    count: docs
                        .iter()
                        .filter(|d| !d.trashed && col.doc_ids.contains(&d.id))
                        .count(),
                    action: RowAction::Navigate(NavTarget::Collection(col.id.clone())),
                })
                .collect();
            drilldown(
                strings.collections.to_string(),
                NavTarget::AllDocs,
                strings.tab_explorer,
                rows,
            )
        }
        NavTarget::Collection(col_id) => {
            let col = ws.collections.iter().find(|c| c.id == *col_id);
            let rows = col.map_or_else(Vec::new, |c| {
                doc_rows(&|d| !d.trashed && c.doc_ids.contains(&d.id))
            });
            drilldown(
                col.map_or_else(|| strings.collections.to_string(), |c| c.name.clone()),
                NavTarget::Collection(String::new()),
                strings.collections,
                rows,
            )
        }
        NavTarget::Tag(tag_id) if tag_id.is_empty() => {
            let rows = ws
                .tags
                .iter()
                .map(|(id, name)| ExplorerRow {
                    id: format!("mobile.explorer.tag.{id}"),
                    label: format!("#{name}"),
                    depth: 0,
                    count: docs
                        .iter()
                        .filter(|d| !d.trashed && d.tags.contains(id))
                        .count(),
                    action: RowAction::Navigate(NavTarget::Tag(id.clone())),
                })
                .collect();
            drilldown(
                strings.tags.to_string(),
                NavTarget::AllDocs,
                strings.tab_explorer,
                rows,
            )
        }
        NavTarget::Tag(tag_id) => {
            let title = ws
                .tags
                .iter()
                .find(|(id, _)| id == tag_id)
                .map_or_else(|| format!("#{tag_id}"), |(_, name)| format!("#{name}"));
            let rows = doc_rows(&|d| !d.trashed && d.tags.contains(tag_id));
            drilldown(title, NavTarget::Tag(String::new()), strings.tags, rows)
        }
        NavTarget::Trash => drilldown(
            strings.trash.to_string(),
            NavTarget::AllDocs,
            strings.tab_explorer,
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
            ExplorerModel {
                is_root: true,
                folders,
                rows: doc_rows(&|d| !d.trashed),
                trash_count: docs.iter().filter(|d| d.trashed).count(),
                ..ExplorerModel::default()
            }
        }
    }
}

/// Height of the Explorer scroll viewport for the content height `effective_h`.
pub(crate) fn explorer_avail_h(effective_h: f32) -> f32 {
    (effective_h - CHROME_H).max(44.0)
}

/// Content geometry of the `All Docs` root for `effective_h` and its row counts.
#[derive(Clone, Copy, Debug)]
pub(crate) struct RootGeometry {
    pub compact: bool,
    pub tight_portrait: bool,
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
    pub(crate) fn new(effective_h: f32, folder_count: usize, doc_count: usize) -> Self {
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
        let org_h = if tight_portrait {
            44.0 + 2.0
        } else {
            3.0 * row_h + 2.0
        };
        let docs_h = if doc_count == 0 {
            0.0
        } else {
            (doc_count as f32) * row_h + 2.0
        };
        let (folder_top, org_top, docs_top) = if compact {
            (pad + 1.0, pad + 1.0, pad + 1.0)
        } else {
            (
                pad + heading_h + gap + 1.0,
                pad + heading_h + gap + folder_h + gap + 1.0,
                pad + heading_h + gap + folder_h + gap + org_h + gap + heading_h + gap + 1.0,
            )
        };
        let content_h = if compact {
            pad * 2.0 + folder_h.max(org_h).max(docs_h)
        } else if doc_count == 0 {
            pad * 2.0 + heading_h + gap + folder_h + gap + org_h
        } else {
            pad * 2.0 + heading_h + gap + folder_h + gap + org_h + gap + heading_h + gap + docs_h
        };
        Self {
            compact,
            tight_portrait,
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
    /// Content height of the current target inside the scroll viewport.
    pub(crate) fn content_h(&self, effective_h: f32) -> f32 {
        if self.is_root {
            RootGeometry::new(effective_h, self.folders.len(), self.rows.len()).content_h
        } else {
            32.0 + (self.rows.len() as f32) * LIST_ROW_H + 2.0
        }
    }

    /// `(avail_h, max_scroll)` of the Explorer scroll viewport.
    pub(crate) fn scroll_metrics(&self, effective_h: f32) -> (f32, f32) {
        let avail_h = explorer_avail_h(effective_h);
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
    use super::{explorer_avail_h, row_window};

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
        let avail_h = explorer_avail_h(844.0);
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
