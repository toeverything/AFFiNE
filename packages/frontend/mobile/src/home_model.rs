//! Cached Home card metadata, navigation rows, and viewport geometry.

use std::{
    cmp::Reverse,
    collections::{BTreeMap, HashMap},
    sync::Arc,
};

use affine_client::{
    DirectKind, FolderForest, FolderForestState, FolderPlacement, NavTarget, Origin,
};
use affine_i18n::Key;
use affine_store::workspace_db::{FavoriteKind, FolderRow};
use ui_tokens::{IconDef, icons};

use crate::{
    Locale,
    explorer_model::row_window_overscan,
    state::{DocMode, MobileAppState, MobileCollection, MobileDocRecord, cached},
};

pub(crate) const HEADER_H: f32 = 56.0;
pub(crate) const TOP_H: f32 = 126.0;
pub(crate) const DENSE_AT: f32 = 52.0;
pub(crate) const ROW_H: f32 = 44.0;
pub(crate) const CARD_W: f32 = 172.0;
pub(crate) const CARD_H: f32 = 210.0;
pub(crate) const CARD_GAP: f32 = 10.0;
pub(crate) const CARD_PAD: f32 = 16.0;
const RECENT_H: f32 = 8.0 + CARD_H + 32.0;
const RECENT_COLLAPSED_H: f32 = 32.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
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
    Yesterday,
    Today,
    Tomorrow,
}

impl HomeDocIcon {
    pub(crate) fn from_doc(doc: &MobileDocRecord, today_date: &str) -> Self {
        if let Some(date) = doc.journal_date.as_deref() {
            return match date.cmp(today_date) {
                std::cmp::Ordering::Less => Self::Yesterday,
                std::cmp::Ordering::Equal => Self::Today,
                std::cmp::Ordering::Greater => Self::Tomorrow,
            };
        }
        match doc.primary_mode {
            DocMode::Page => Self::Page,
            DocMode::Edgeless => Self::Edgeless,
        }
    }

    pub(crate) fn icon_def(self) -> IconDef {
        match self {
            Self::Page => icons::PAGE,
            Self::Edgeless => icons::EDGELESS,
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
    OpenDoc(String, Origin, HomeDocIcon),
    Tag(String, Option<String>),
    Navigate(NavTarget),
    None,
}

#[derive(Clone, Debug)]
pub(crate) struct HomeRow {
    pub(crate) id: String,
    pub(crate) title: String,
    pub(crate) depth: usize,
    pub(crate) action: HomeRowAction,
}

#[derive(Debug)]
pub(crate) struct HomeModel {
    pub(crate) recent: Vec<HomeDocRow>,
    pub(crate) recent_expanded: bool,
    pub(crate) rows: Vec<HomeRow>,
}

pub(crate) struct HomeKey {
    locale: Locale,
    today_date: String,
    docs_rev: u64,
    folder_rev: u64,
    folders_resolved: bool,
    home_rev: u64,
    navigation_revision: u64,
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
            && self.navigation_revision == ws.navigation_revision
            && self.tags == ws.tags
            && self.tag_colors == ws.tag_colors
            && self.collections == ws.collections
    }
}

pub(crate) fn home_model(state: &mut MobileAppState) -> Arc<HomeModel> {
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
        let expanded = !state.home.collapsed_sections.contains(&section);
        rows.push(HomeRow {
            id: section.id().to_string(),
            title: section.title(locale).to_string(),
            depth: 0,
            action: HomeRowAction::Section(section, expanded),
        });
        if !expanded {
            continue;
        }
        let start = rows.len();
        match section {
            HomeSection::Favorites => append_favorite_rows(&mut rows, state, forest),
            HomeSection::Organize => match forest {
                FolderForestState::Ready(forest) => append_organize_rows(&mut rows, state, forest),
                FolderForestState::Unresolved => rows.push(HomeRow {
                    id: "mobile.home.section.organize.loading".to_string(),
                    title: Key::MobileHomeLoadingFolders.t(locale).to_string(),
                    depth: 0,
                    action: HomeRowAction::None,
                }),
            },
            HomeSection::Collections => {
                rows.extend(ws.collections.iter().map(|collection| HomeRow {
                    id: format!("mobile.home.collection.{}", collection.id),
                    title: collection.name.clone(),
                    depth: 0,
                    action: HomeRowAction::Navigate(NavTarget::Collection(collection.id.clone())),
                }))
            }
            HomeSection::Tags => rows.extend(ws.tags.iter().map(|(id, name)| HomeRow {
                id: format!("mobile.home.tag.{id}"),
                title: name.clone(),
                depth: 0,
                action: HomeRowAction::Tag(id.clone(), ws.tag_colors.get(id).cloned()),
            })),
            HomeSection::Recent => {}
        }
        if rows.len() == start {
            rows.push(HomeRow {
                id: format!("{}.empty", section.id()),
                title: section.empty(locale).to_string(),
                depth: 0,
                action: HomeRowAction::None,
            });
        }
    }
    HomeModel {
        recent,
        recent_expanded: !state.home.collapsed_sections.contains(&HomeSection::Recent),
        rows,
    }
}

fn favorite_doc_row(doc: &MobileDocRecord, locale: Locale, today_date: &str) -> HomeRow {
    HomeRow {
        id: format!("mobile.home.fav.{}", doc.id),
        title: doc.display_title(locale),
        depth: 0,
        action: HomeRowAction::OpenDoc(
            doc.id.clone(),
            Origin::Direct(DirectKind::Home),
            HomeDocIcon::from_doc(doc, today_date),
        ),
    }
}

fn append_favorite_rows(
    rows: &mut Vec<HomeRow>,
    state: &MobileAppState,
    forest: &FolderForestState,
) {
    let ws = state.active_workspace();
    let locale = state.locale();
    let today_date = state.today_date.as_str();
    let Some(records) = &ws.favorite_records else {
        rows.extend(
            ws.docs()
                .iter()
                .filter(|doc| doc.is_favorite && !doc.trashed)
                .map(|doc| favorite_doc_row(doc, locale, today_date)),
        );
        return;
    };

    for record in records {
        let target = &record.target;
        let id = &target.id;
        let (title, destination) = match target.kind {
            FavoriteKind::Doc => {
                if let Some(doc) = ws.doc(id).filter(|doc| !doc.trashed) {
                    rows.push(favorite_doc_row(doc, locale, today_date));
                }
                continue;
            }
            FavoriteKind::Folder => {
                let FolderForestState::Ready(forest) = forest else {
                    continue;
                };
                let Some(folder) = forest.folder_chain(id).and_then(|chain| chain.last()) else {
                    continue;
                };
                (&folder.name, NavTarget::Folder(id.clone()))
            }
            FavoriteKind::Collection => {
                let Some(collection) = ws
                    .collections
                    .iter()
                    .find(|collection| &collection.id == id)
                else {
                    continue;
                };
                (&collection.name, NavTarget::Collection(id.clone()))
            }
            FavoriteKind::Tag => {
                let Some((_, name)) = ws.tags.iter().find(|(key, _)| key == id) else {
                    continue;
                };
                rows.push(HomeRow {
                    id: format!("mobile.home.fav.{}", target.key()),
                    title: name.clone(),
                    depth: 0,
                    action: HomeRowAction::Tag(id.clone(), ws.tag_colors.get(id).cloned()),
                });
                continue;
            }
        };
        rows.push(HomeRow {
            id: format!("mobile.home.fav.{}", target.key()),
            title: title.clone(),
            depth: 0,
            action: HomeRowAction::Navigate(destination),
        });
    }
}

enum OrganizeItem<'a> {
    Folder(&'a FolderRow),
    Doc(&'a FolderPlacement, &'a MobileDocRecord),
}

impl OrganizeItem<'_> {
    fn position(&self) -> (&str, &str) {
        match self {
            Self::Folder(row) => (&row.index, &row.id),
            Self::Doc(link, _) => (&link.leaf_index, &link.link_id),
        }
    }
}

fn append_organize_rows(rows: &mut Vec<HomeRow>, state: &MobileAppState, forest: &FolderForest) {
    let ws = state.active_workspace();
    let mut siblings = HashMap::<Option<&str>, Vec<OrganizeItem<'_>>>::new();
    for row in forest.list_valid_folders() {
        siblings
            .entry(row.parent_id.as_deref())
            .or_default()
            .push(OrganizeItem::Folder(row));
    }
    for doc in ws.docs().iter().filter(|doc| !doc.trashed) {
        for placement in forest.placements_for_doc(&doc.id) {
            let parent = placement
                .ancestors
                .last()
                .map(|folder| folder.folder_id.as_str());
            siblings
                .entry(parent)
                .or_default()
                .push(OrganizeItem::Doc(placement, doc));
        }
    }
    let mut push_children = |parent, depth, stack: &mut Vec<_>| {
        if let Some(mut children) = siblings.remove(&parent) {
            children.sort_unstable_by(|a, b| b.position().cmp(&a.position()));
            stack.extend(children.into_iter().map(|item| (item, depth)));
        }
    };
    let mut stack = Vec::new();
    push_children(None, 0, &mut stack);
    while let Some((item, depth)) = stack.pop() {
        match item {
            OrganizeItem::Folder(folder) => {
                let expanded = !state.home.collapsed_folders.contains(&folder.id);
                rows.push(HomeRow {
                    id: format!("mobile.home.folder.{}", folder.id),
                    title: folder.data.clone(),
                    depth,
                    action: HomeRowAction::Folder(folder.id.clone(), expanded),
                });
                if expanded {
                    push_children(Some(folder.id.as_str()), depth + 1, &mut stack);
                }
            }
            OrganizeItem::Doc(placement, doc) => rows.push(HomeRow {
                id: format!("mobile.home.placement.{}", placement.link_id),
                title: doc.display_title(state.locale()),
                depth,
                action: HomeRowAction::OpenDoc(
                    doc.id.clone(),
                    Origin::Placement {
                        link_id: placement.link_id.clone(),
                    },
                    HomeDocIcon::from_doc(doc, &state.today_date),
                ),
            }),
        }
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
            ROW_H
                + if model.recent_expanded {
                    RECENT_H
                } else {
                    RECENT_COLLAPSED_H
                }
        };
        let tree_top = TOP_H + recent;
        let max_scroll = (tree_top + model.rows.len() as f32 * ROW_H + 16.0 - viewport_h).max(0.0);
        Self {
            viewport_h,
            tree_top,
            scroll_y: clamp_scroll(scroll_y, max_scroll),
            max_scroll,
        }
    }

    pub(crate) fn tree_window(self, count: usize) -> ui_kit::VirtualWindow {
        row_window_overscan(
            count,
            ROW_H,
            self.tree_top,
            self.scroll_y,
            self.viewport_h,
            ROW_H,
        )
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

pub(crate) fn activate_home_row(state: &mut MobileAppState, action: &HomeRowAction) -> bool {
    match action {
        HomeRowAction::Section(section, _) => state.toggle_home_section(*section),
        HomeRowAction::Folder(id, _) => state.toggle_home_folder(id),
        HomeRowAction::OpenDoc(id, origin, _) => state.open_doc(id, origin.clone()),
        HomeRowAction::Tag(id, _) => state.navigate_target(
            NavTarget::Tag(id.clone()),
            Origin::Direct(affine_client::DirectKind::Home),
        ),
        HomeRowAction::Navigate(target) => state.navigate_target(
            target.clone(),
            Origin::Direct(affine_client::DirectKind::Home),
        ),
        HomeRowAction::None => return false,
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::showcase::seed_showcase_state;
    use affine_client::{HostKind, WorkspaceSession};
    use affine_store::workspace_db::{
        FavoritePosition, FavoriteRef, NavigationEdit, UserdataTableName, WorkspaceCollection,
        WorkspaceDb, WorkspaceTag,
    };
    use ui_tokens::ThemeMode;

    #[test]
    fn recent_cards_order_unique_workspace_tags_and_count_only_valid_tags() {
        let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
        let ws = state.active_workspace_mut();
        ws.tags = ["a", "b", "c"].map(|id| (id.into(), id.into())).to_vec();
        ws.docs_mut().retain(|doc| doc.id == "doc-arch");
        for (ids, expected, more) in [
            (&["deleted", "c", "c"][..], &["c"][..], false),
            (&["b", "a", "b"][..], &["a", "b"][..], false),
            (&["c", "a", "b", "a"][..], &["a", "b"][..], true),
        ] {
            state
                .active_workspace_mut()
                .doc_mut("doc-arch")
                .unwrap()
                .tags = ids.iter().map(|id| (*id).into()).collect();
            let model = home_model(&mut state);
            let card = &model.recent[0];
            assert_eq!(
                card.tags
                    .iter()
                    .map(|(id, _)| id.as_str())
                    .collect::<Vec<_>>(),
                expected
            );
            assert_eq!(card.has_more_tags, more);
        }
    }

    #[test]
    fn organize_keeps_mixed_sibling_order_and_root_document_placements() {
        let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
        let workspace = state.active_workspace_mut();
        let row = |id: &str, parent: Option<&str>, kind: &str, data: &str, index: &str| FolderRow {
            id: id.to_owned(),
            parent_id: parent.map(str::to_owned),
            folder_type: kind.to_owned(),
            data: data.to_owned(),
            index: index.to_owned(),
        };
        workspace.folder_rows = vec![
            row("parent", None, "folder", "Parent", "a1"),
            row("root-link", None, "doc", "doc-journal", "a0"),
            row("child", Some("parent"), "folder", "Child", "a1"),
            row("doc-a", Some("parent"), "doc", "doc-arch", "a0"),
            row("nested-doc", Some("child"), "doc", "doc-arch", "a0"),
            row("doc-b", Some("parent"), "doc", "doc-sync", "a2"),
        ];
        workspace.folder_revision += 1;
        let model = home_model(&mut state);
        let visible: Vec<_> = model
            .rows
            .iter()
            .filter_map(|row| {
                row.id
                    .strip_prefix("mobile.home.folder.")
                    .or_else(|| row.id.strip_prefix("mobile.home.placement."))
                    .map(|id| (id, row.depth))
            })
            .collect();
        assert_eq!(
            visible,
            [
                ("root-link", 0),
                ("parent", 0),
                ("doc-a", 1),
                ("child", 1),
                ("nested-doc", 2),
                ("doc-b", 1)
            ]
        );
    }

    #[test]
    fn favorites_projects_all_remote_types_in_order_and_invalidates_on_reorder() {
        let session = WorkspaceSession::new(
            "favorites-test",
            "tester",
            410,
            HostKind::Native,
            "local",
            "https://app.affine.pro",
            100,
        )
        .unwrap();
        let mut bridge = crate::MobileWorkspaceBridge::new(session);
        let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
        let (doc, _) = bridge
            .create_and_open_document(&mut state, "Quarterly Plan", None, 200)
            .unwrap();
        let folder = bridge
            .create_folder(&mut state, None, "Travel Notes", 210)
            .unwrap();
        for edit in [
            NavigationEdit::CreateTag(WorkspaceTag {
                id: "urgent".into(),
                name: "Urgent".into(),
                color: "#345678".into(),
            }),
            NavigationEdit::CreateCollection(WorkspaceCollection {
                id: "budget".into(),
                name: "Budget".into(),
                allow_list: vec![doc.id.as_str().into()],
                filters: Vec::new(),
            }),
        ] {
            bridge
                .session()
                .directory()
                .lock_directory()
                .db_mut()
                .edit_navigation(&edit, 220)
                .unwrap();
        }
        let targets = [
            FavoriteRef::new(FavoriteKind::Doc, doc.id.as_str()),
            FavoriteRef::new(FavoriteKind::Folder, &folder),
            FavoriteRef::new(FavoriteKind::Collection, "budget"),
            FavoriteRef::new(FavoriteKind::Tag, "urgent"),
        ];
        let mut peer = WorkspaceDb::new("favorites-test", "tester", 411);
        for target in &targets {
            let update = peer
                .place_favorite(target, FavoritePosition::Last)
                .unwrap()
                .unwrap();
            bridge
                .session()
                .directory()
                .lock_directory()
                .db_mut()
                .load_userdata_table(UserdataTableName::Favorite, &update)
                .unwrap();
        }
        assert!(bridge.sync_into_state(&mut state, 300));
        let favorite_rows = |model: &HomeModel| {
            model
                .rows
                .iter()
                .filter(|row| row.id.starts_with("mobile.home.fav."))
                .map(|row| row.title.clone())
                .collect::<Vec<_>>()
        };
        let model = home_model(&mut state);
        assert_eq!(
            favorite_rows(&model),
            ["Quarterly Plan", "Travel Notes", "Budget", "Urgent"]
        );
        let update = peer
            .place_favorite(&targets[3], FavoritePosition::First)
            .unwrap()
            .unwrap();
        bridge
            .session()
            .directory()
            .lock_directory()
            .db_mut()
            .load_userdata_table(UserdataTableName::Favorite, &update)
            .unwrap();
        assert!(
            bridge.sync_into_state(&mut state, 310),
            "reordering must repaint"
        );
        let model = home_model(&mut state);
        assert_eq!(
            favorite_rows(&model),
            ["Urgent", "Quarterly Plan", "Travel Notes", "Budget"]
        );
        let folder_row = model
            .rows
            .iter()
            .find(|row| row.title == "Travel Notes")
            .unwrap();
        assert!(activate_home_row(&mut state, &folder_row.action));
        assert_eq!(
            state.active_workspace().history.current().unwrap().target,
            NavTarget::Folder(folder)
        );
    }

    #[test]
    fn home_doc_icon_maps_modes_and_journal_dates_and_invalidates_on_day_rollover() {
        let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
        let mut doc = state.doc_by_id("doc-sync").unwrap().clone();
        for (mode, journal_date, expected_icon, expected_def) in [
            (DocMode::Page, None, HomeDocIcon::Page, icons::PAGE),
            (
                DocMode::Edgeless,
                None,
                HomeDocIcon::Edgeless,
                icons::EDGELESS,
            ),
            (
                DocMode::Page,
                Some("2026-11-24"),
                HomeDocIcon::Yesterday,
                icons::YESTERDAY,
            ),
            (
                DocMode::Edgeless,
                Some("2026-11-25"),
                HomeDocIcon::Today,
                icons::TODAY,
            ),
            (
                DocMode::Page,
                Some("2026-11-26"),
                HomeDocIcon::Tomorrow,
                icons::TOMORROW,
            ),
        ] {
            doc.primary_mode = mode;
            doc.journal_date = journal_date.map(str::to_owned);
            let icon = HomeDocIcon::from_doc(&doc, &state.today_date);
            assert_eq!(icon, expected_icon, "{mode:?} / {journal_date:?}");
            assert_eq!(icon.icon_def(), expected_def, "{mode:?} / {journal_date:?}");
        }

        {
            let ws = state.active_workspace_mut();
            ws.doc_mut("doc-journal").unwrap().is_favorite = true;
            ws.folder_rows.push(FolderRow {
                id: "l-journal-roll".into(),
                parent_id: Some("f-eng".into()),
                data: "doc-journal".into(),
                folder_type: "doc".into(),
                index: "a3".into(),
            });
            ws.folder_revision += 1;
        }
        let icon_for = |model: &HomeModel, id: &str| {
            model
                .rows
                .iter()
                .find(|row| row.id == id)
                .and_then(|row| match &row.action {
                    HomeRowAction::OpenDoc(_, _, icon) => Some(*icon),
                    _ => None,
                })
        };
        for (today, expected) in [
            ("2026-11-24", HomeDocIcon::Tomorrow),
            ("2026-11-25", HomeDocIcon::Today),
            ("2026-11-26", HomeDocIcon::Yesterday),
        ] {
            state.today_date = today.into();
            let model = home_model(&mut state);
            assert_eq!(
                icon_for(&model, "mobile.home.fav.doc-journal"),
                Some(expected),
                "favorite journal icon when today={today}"
            );
            assert_eq!(
                icon_for(&model, "mobile.home.placement.l-journal-roll"),
                Some(expected),
                "organize journal icon when today={today}"
            );
        }
    }

    #[test]
    fn tree_rows_distinguish_doc_modes_journals_and_tag_colors() {
        let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
        let ws = state.active_workspace_mut();
        ws.docs_mut()[0].primary_mode = DocMode::Edgeless;
        ws.docs_mut()[2].is_favorite = true;
        ws.folder_rows.push(FolderRow {
            id: "l-journal-eng".into(),
            parent_id: Some("f-eng".into()),
            data: "doc-journal".into(),
            folder_type: "doc".into(),
            index: "a2".into(),
        });
        ws.folder_revision += 1;
        let model = home_model(&mut state);
        let row_icon = |id: &str| {
            model
                .rows
                .iter()
                .find(|row| row.id == id)
                .and_then(|row| match &row.action {
                    HomeRowAction::OpenDoc(_, _, icon) => Some(*icon),
                    _ => None,
                })
        };
        assert_eq!(
            row_icon("mobile.home.fav.doc-arch"),
            Some(HomeDocIcon::Edgeless)
        );
        assert_eq!(
            row_icon("mobile.home.fav.doc-sync"),
            Some(HomeDocIcon::Page)
        );
        assert_eq!(
            row_icon("mobile.home.placement.l-journal-eng"),
            Some(HomeDocIcon::Today)
        );
        let rust_color = model.rows.iter().find_map(|row| match &row.action {
            HomeRowAction::Tag(id, color) if id == "rust" => color.as_deref(),
            _ => None,
        });
        assert_eq!(rust_color, Some("var(--affine-palette-line-red)"));
    }

    #[test]
    fn localized_home_copy_covers_empty_and_loading_states() {
        for locale in [Locale::ZhHans, Locale::Ar] {
            let mut state = seed_showcase_state(locale, ThemeMode::Dark, "2026-11-25");
            let ws = state.active_workspace_mut();
            ws.collections.clear();
            ws.tags.clear();
            ws.folder_rows.clear();
            ws.folder_revision += 1;
            for doc in ws.docs_mut() {
                doc.is_favorite = false;
                doc.body_preview.clear();
            }
            assert!(!Key::MobileHomeQuickSearch.t(locale).is_ascii());
            assert!(!HomeSection::Recent.title(locale).is_ascii());
            for (resolved, expected) in [
                (true, Key::MobileHomeNoFolders.t(locale)),
                (false, Key::MobileHomeLoadingFolders.t(locale)),
            ] {
                state.active_workspace_mut().folders_resolved = resolved;
                let model = home_model(&mut state);
                assert!(model.rows.iter().all(|row| !row.title.is_ascii()));
                assert!(model.rows.iter().any(|row| row.title == expected));
                assert!(
                    model
                        .recent
                        .iter()
                        .all(|doc| doc.body_preview == Key::MobileHomeEmptyDoc.t(locale))
                );
                assert_eq!(
                    model
                        .rows
                        .iter()
                        .any(|row| row.id == "mobile.home.section.organize.empty"),
                    resolved
                );
            }
        }
    }
}
