//! Cached Home card metadata, navigation rows, and viewport geometry.

use std::{cmp::Reverse, collections::BTreeMap, sync::Arc};

use affine_client::{FolderForestState, NavTarget, Origin};
use affine_i18n::Key;
use ui_tokens::{IconDef, icons};

#[cfg(test)]
mod bridge_tests;
mod rows;
#[cfg(test)]
mod tests;

use rows::{append_branch, section_row};
pub(crate) use rows::{home_expansion_is_valid, path_component, refresh_home_branch};

use crate::{
    Locale,
    state::{DocMode, MobileAppState, MobileCollection, MobileDocRecord, cached},
};

pub(crate) const HEADER_H: f32 = 56.0;
pub(crate) const TOP_H: f32 = 126.0;
pub(crate) const DENSE_AT: f32 = 52.0;
pub(crate) const ROW_H: f32 = 48.0;
pub(crate) const RECENT_HEADER_H: f32 = 25.0;
pub(crate) const TREE_BOTTOM_PAD: f32 = 32.0;
pub(crate) const DISCLOSURE_WIDTH: f32 = 40.0;
pub(crate) const CARD_W: f32 = 172.0;
pub(crate) const CARD_H: f32 = 210.0;
pub(crate) const CARD_GAP: f32 = 10.0;
pub(crate) const CARD_PAD: f32 = 16.0;
const RECENT_H: f32 = 8.0 + CARD_H + 32.0;
const RECENT_COLLAPSED_H: f32 = 32.0;

#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize,
)]
pub(crate) enum HomeSection {
    Recent,
    Favorites,
    Organize,
    Collections,
    Tags,
}

impl HomeSection {
    pub(crate) const TREE: [Self; 4] = [
        Self::Favorites,
        Self::Organize,
        Self::Collections,
        Self::Tags,
    ];

    pub(crate) fn id(self) -> &'static str {
        match self {
            Self::Recent => "mobile.home.section.recent",
            Self::Favorites => "mobile.home.section.favorites",
            Self::Organize => "mobile.home.section.organize",
            Self::Collections => "mobile.home.section.collections",
            Self::Tags => "mobile.home.section.tags",
        }
    }

    pub(crate) fn title(self, locale: Locale) -> &'static str {
        match self {
            Self::Recent => Key::MobileHomeRecent.t(locale),
            Self::Favorites => Key::MobileShellFavorites.t(locale),
            Self::Organize => Key::MobileHomeOrganize.t(locale),
            Self::Collections => Key::MobileShellCollections.t(locale),
            Self::Tags => Key::MobileShellTags.t(locale),
        }
    }

    pub(crate) fn height(self, expanded: bool) -> f32 {
        if self == Self::Recent {
            return RECENT_HEADER_H;
        }
        let height = if expanded { 33.0 } else { 25.0 };
        height + self.top_padding()
    }

    pub(crate) fn top_padding(self) -> f32 {
        if matches!(self, Self::Recent | Self::Favorites) {
            0.0
        } else {
            32.0
        }
    }

    fn empty(self, locale: Locale) -> &'static str {
        match self {
            Self::Recent => "",
            Self::Favorites => Key::MobileHomeNoFavorites.t(locale),
            Self::Organize => Key::MobileHomeNoFolders.t(locale),
            Self::Collections => Key::MobileHomeNoCollections.t(locale),
            Self::Tags => Key::MobileHomeNoTags.t(locale),
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct HomeDocRow {
    pub(crate) id: String,
    pub(crate) title: String,
    pub(crate) body_preview: String,
    pub(crate) tags: Vec<(String, String)>,
    pub(crate) is_favorite: bool,
    pub(crate) has_more_tags: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HomeDocIcon {
    Page,
    Edgeless,
    LinkedPage,
    LinkedEdgeless,
    Yesterday,
    Today,
    Tomorrow,
}

impl HomeDocIcon {
    pub(crate) fn from_doc(doc: &MobileDocRecord, today_date: &str) -> Self {
        Self::for_doc(doc, today_date, false)
    }

    pub(crate) fn from_linked_doc(doc: &MobileDocRecord, today_date: &str) -> Self {
        Self::for_doc(doc, today_date, true)
    }

    fn for_doc(doc: &MobileDocRecord, today_date: &str, is_linked: bool) -> Self {
        if let Some(date) = doc.journal_date.as_deref() {
            return match date.cmp(today_date) {
                std::cmp::Ordering::Less => Self::Yesterday,
                std::cmp::Ordering::Equal => Self::Today,
                std::cmp::Ordering::Greater => Self::Tomorrow,
            };
        }
        match (doc.primary_mode, is_linked) {
            (DocMode::Page, false) => Self::Page,
            (DocMode::Edgeless, false) => Self::Edgeless,
            (DocMode::Page, true) => Self::LinkedPage,
            (DocMode::Edgeless, true) => Self::LinkedEdgeless,
        }
    }

    pub(crate) fn icon_def(self) -> IconDef {
        match self {
            Self::Page => icons::PAGE,
            Self::Edgeless => icons::EDGELESS,
            Self::LinkedPage => icons::LINKED_PAGE,
            Self::LinkedEdgeless => icons::LINKED_EDGELESS,
            Self::Yesterday => icons::YESTERDAY,
            Self::Today => icons::TODAY,
            Self::Tomorrow => icons::TOMORROW,
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) enum HomeRowAction {
    Section(HomeSection, bool),
    Folder(String, bool),
    OpenDoc(String, Origin, HomeDocIcon, Option<bool>),
    Add(HomeAdd),
    Tag(String, Option<String>),
    Navigate(NavTarget),
    None,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum HomeAdd {
    Favorite,
    Folder(String),
    LinkedDoc(String),
}

impl HomeAdd {
    pub(crate) fn key(&self) -> Key {
        match self {
            Self::Favorite => Key::MobileHomeNewFavoriteDoc,
            Self::Folder(_) => Key::MobileHomeNewFolderDoc,
            Self::LinkedDoc(_) => Key::MobileHomeNewLinkedDoc,
        }
    }

    pub(crate) fn permitted(&self, state: &MobileAppState) -> bool {
        state.home_workspace_is_writable()
            && match self {
                Self::Favorite => true,
                Self::Folder(id) => state
                    .active_workspace()
                    .folder_rows
                    .iter()
                    .any(|row| row.id == *id && row.folder_type == "folder"),
                Self::LinkedDoc(id) => {
                    state.active_workspace().outbound_refs_are_ready(id)
                        && state.can_write_doc(state.active_workspace_id(), id)
                        && state.doc_by_id(id).is_some_and(|doc| !doc.trashed)
                }
            }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct HomeRow {
    pub(crate) id: String,
    pub(crate) title: String,
    pub(crate) depth: usize,
    pub(crate) action: HomeRowAction,
}

impl HomeRow {
    pub(crate) fn height(&self) -> f32 {
        match self.action {
            HomeRowAction::Section(section, expanded) => section.height(expanded),
            _ => ROW_H,
        }
    }

    pub(crate) fn disclosure(&self) -> Option<bool> {
        match self.action {
            HomeRowAction::OpenDoc(_, _, _, expanded) => expanded,
            HomeRowAction::Folder(_, expanded) => Some(expanded),
            _ => None,
        }
    }

    pub(crate) fn disclosure_id(&self) -> String {
        format!("{}.toggle", self.id)
    }
}

#[derive(Clone, Debug)]
pub(crate) struct HomeModel {
    pub(crate) recent: Vec<HomeDocRow>,
    pub(crate) recent_expanded: bool,
    pub(crate) rows: Vec<Arc<HomeRow>>,
    metrics: ui_kit::VirtualList,
}

pub(crate) struct HomeKey {
    locale: Locale,
    today_date: String,
    docs_rev: u64,
    folder_rev: u64,
    folders_resolved: bool,
    home_rev: u64,
    navigation_revision: u64,
    writable: bool,
    tags: Vec<(String, String)>,
    tag_colors: BTreeMap<String, String>,
    collections: Vec<MobileCollection>,
}

impl HomeKey {
    fn matches(&self, state: &MobileAppState) -> bool {
        let ws = state.active_workspace();
        self.docs_rev == ws.docs_revision()
            && self.locale == state.locale()
            && self.today_date == state.today_date
            && self.folder_rev == ws.folder_revision
            && self.folders_resolved == ws.folders_resolved
            && self.home_rev == state.home.revision
            && self.writable == state.home_workspace_is_writable()
            && self.navigation_revision == ws.navigation_revision
            && self.tags == ws.tags
            && self.tag_colors == ws.tag_colors
            && self.collections == ws.collections
    }
}

pub(crate) fn home_model(state: &mut MobileAppState) -> Arc<HomeModel> {
    state
        .home
        .switch_workspace(&state.workspace_store[state.active_workspace_idx].scope);
    {
        let slot = state
            .active_workspace()
            .derived
            .home
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        if let Some((key, model)) = slot.as_ref()
            && key.matches(state)
        {
            return Arc::clone(model);
        }
    }
    let forest = state.forest_state();
    let ws = state.active_workspace();
    cached(
        &ws.derived.home,
        ws.derived.home_builds(),
        |key| key.matches(state),
        || {
            let key = HomeKey {
                locale: state.locale(),
                today_date: state.today_date.clone(),
                docs_rev: ws.docs_revision(),
                folder_rev: ws.folder_revision,
                folders_resolved: ws.folders_resolved,
                home_rev: state.home.revision,
                navigation_revision: ws.navigation_revision,
                writable: state.home_workspace_is_writable(),
                tags: ws.tags.clone(),
                tag_colors: ws.tag_colors.clone(),
                collections: ws.collections.clone(),
            };
            (key, build_model(state, &forest))
        },
    )
}

fn build_model(state: &MobileAppState, forest: &FolderForestState) -> HomeModel {
    let ws = state.active_workspace();
    let locale = state.locale();
    let docs = ws.docs().iter().filter(|doc| !doc.trashed);
    let mut by_recent: Vec<_> = docs.clone().collect();
    let by_date = |doc: &&crate::state::MobileDocRecord| Reverse(doc.updated_at_ms);
    if by_recent.len() > 5 {
        by_recent.select_nth_unstable_by(5, |a, b| {
            by_date(a).cmp(&by_date(b)).then_with(|| a.id.cmp(&b.id))
        });
        by_recent.truncate(5);
    }
    by_recent.sort_unstable_by(|a, b| by_date(a).cmp(&by_date(b)).then_with(|| a.id.cmp(&b.id)));
    let tag_order = crate::state::WorkspaceTagOrder::new(&ws.tags);
    let recent = by_recent
        .into_iter()
        .map(|doc| {
            let tags = tag_order.ordered(&doc.tags);
            HomeDocRow {
                id: doc.id.clone(),
                title: doc.display_title(locale),
                body_preview: {
                    let preview = doc.body_preview.trim();
                    if preview.is_empty() {
                        Key::MobileHomeEmptyDoc.t(locale)
                    } else {
                        preview
                    }
                    .to_string()
                },
                tags: tags
                    .iter()
                    .take(2)
                    .map(|&index| ws.tags[index].clone())
                    .collect(),
                is_favorite: doc.is_favorite,
                has_more_tags: tags.len() > 2,
            }
        })
        .collect();
    let mut rows = Vec::new();
    for section in HomeSection::TREE {
        let header = section_row(state, section);
        rows.push(Arc::new(header.clone()));
        append_branch(&mut rows, state, forest, &header, &[]);
    }
    let metrics = ui_kit::VirtualList::variable(rows.iter().map(|row| row.height()).collect());
    HomeModel {
        recent,
        recent_expanded: !state
            .home
            .expansion
            .collapsed_sections
            .contains(&HomeSection::Recent),
        rows,
        metrics,
    }
}

#[derive(Clone, Copy)]
pub(crate) struct HomeGeometry {
    pub(crate) viewport_h: f32,
    pub(crate) tree_top: f32,
    pub(crate) scroll_y: f32,
    pub(crate) max_scroll: f32,
}

impl HomeGeometry {
    pub(crate) fn new(viewport_h: f32, scroll_y: f32, model: &HomeModel) -> Self {
        let recent = if model.recent.is_empty() {
            0.0
        } else {
            RECENT_HEADER_H
                + if model.recent_expanded {
                    RECENT_H
                } else {
                    RECENT_COLLAPSED_H
                }
        };
        let tree_top = TOP_H + recent;
        let max_scroll =
            (tree_top + model.metrics.total_height() + TREE_BOTTOM_PAD - viewport_h).max(0.0);
        Self {
            viewport_h,
            tree_top,
            scroll_y: clamp_scroll(scroll_y, max_scroll),
            max_scroll,
        }
    }

    pub(crate) fn tree_window(self, model: &HomeModel) -> ui_kit::VirtualWindow {
        let scroll = self.scroll_y - self.tree_top;
        let viewport = self.viewport_h + scroll.min(0.0);
        model
            .metrics
            .window(viewport.max(0.0), scroll.max(0.0), ROW_H)
    }

    pub(crate) fn row_top(self, model: &HomeModel, index: usize) -> f32 {
        self.tree_top + model.metrics.item_offset(index).unwrap_or_default()
    }

    pub(crate) fn contains(self, top: f32, height: f32) -> bool {
        top >= self.scroll_y && top + height <= self.scroll_y + self.viewport_h
    }

    pub(crate) fn visible(self, top: f32, height: f32) -> bool {
        top + height > self.scroll_y && top < self.scroll_y + self.viewport_h
    }
}

pub(crate) fn recent_max_scroll(count: usize, width: f32) -> f32 {
    (count as f32 * (CARD_W + CARD_GAP) - CARD_GAP + 2.0 * CARD_PAD - width).max(0.0)
}

pub(crate) fn clamp_scroll(scroll: f32, max: f32) -> f32 {
    if scroll.is_finite() {
        scroll.clamp(0.0, max)
    } else {
        0.0
    }
}

pub(crate) fn activate_home_row(state: &mut MobileAppState, row: &HomeRow) -> bool {
    match &row.action {
        HomeRowAction::Section(section, _) => state.toggle_home_section(*section),
        HomeRowAction::Folder(..) => return state.toggle_home_disclosure(row),
        HomeRowAction::OpenDoc(id, origin, ..) => state.open_doc(id, origin.clone()),
        HomeRowAction::Tag(id, _) => state.navigate_target(
            NavTarget::Tag(id.clone()),
            Origin::Direct(affine_client::DirectKind::Home),
        ),
        HomeRowAction::Navigate(target) => state.navigate_target(
            target.clone(),
            Origin::Direct(affine_client::DirectKind::Home),
        ),
        HomeRowAction::Add(_) | HomeRowAction::None => return false,
    }
    true
}
