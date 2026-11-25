//! Project visible Home tree branches from workspace navigation data.

use std::{collections::HashSet, sync::Arc};

use affine_client::{
    DirectKind, FolderForest, FolderForestState, FolderPlacement, NavTarget, Origin,
};
use affine_i18n::Key;
use affine_store::workspace_db::{FavoriteKind, FavoriteRef, FolderRow};

use crate::state::{MobileAppState, MobileDocRecord};

use super::{HomeAdd, HomeDocIcon, HomeRow, HomeRowAction, HomeSection};

pub(super) fn section_row(state: &MobileAppState, section: HomeSection) -> HomeRow {
    let expanded = !state.home.expansion.collapsed_sections.contains(&section);
    HomeRow {
        id: section.id().to_string(),
        title: section.title(state.locale()).to_string(),
        depth: 0,
        action: HomeRowAction::Section(section, expanded),
    }
}

fn section_children(
    state: &MobileAppState,
    forest: &FolderForestState,
    section: HomeSection,
) -> Vec<HomeRow> {
    let ws = state.active_workspace();
    let locale = state.locale();
    let mut rows = match section {
        HomeSection::Favorites => favorite_rows(state, forest),
        HomeSection::Organize => match forest {
            FolderForestState::Ready(forest) => folder_children(state, forest, None, None, 0),
            FolderForestState::Unresolved => vec![HomeRow {
                id: "mobile.home.section.organize.loading".to_string(),
                title: Key::MobileHomeLoadingFolders.t(locale).to_string(),
                depth: 0,
                action: HomeRowAction::None,
            }],
        },
        HomeSection::Collections => ws
            .collections
            .iter()
            .map(|collection| HomeRow {
                id: format!("mobile.home.collection.{}", collection.id),
                title: collection.name.clone(),
                depth: 0,
                action: HomeRowAction::Navigate(NavTarget::Collection(collection.id.clone())),
            })
            .collect(),
        HomeSection::Tags => ws
            .tags
            .iter()
            .map(|(id, name)| HomeRow {
                id: format!("mobile.home.tag.{id}"),
                title: name.clone(),
                depth: 0,
                action: HomeRowAction::Tag(id.clone(), ws.tag_colors.get(id).cloned()),
            })
            .collect(),
        HomeSection::Recent => Vec::new(),
    };
    if section == HomeSection::Favorites && state.home_workspace_is_writable() {
        rows.push(add_row(state, section.id(), 0, HomeAdd::Favorite));
    }
    if rows.is_empty() {
        rows.push(HomeRow {
            id: format!("{}.empty", section.id()),
            title: section.empty(locale).to_string(),
            depth: 0,
            action: HomeRowAction::None,
        });
    }
    rows
}

fn add_row(state: &MobileAppState, parent: &str, depth: usize, action: HomeAdd) -> HomeRow {
    HomeRow {
        id: format!("{parent}.add"),
        title: action.key().t(state.locale()).to_string(),
        depth,
        action: HomeRowAction::Add(action),
    }
}

fn doc_row(
    state: &MobileAppState,
    id: String,
    doc: &MobileDocRecord,
    depth: usize,
    origin: Origin,
    cycle: bool,
    is_linked: bool,
) -> HomeRow {
    let expanded = (!cycle).then(|| state.home.expansion.overrides.contains_key(&id));
    let icon = if is_linked {
        HomeDocIcon::from_linked_doc(doc, &state.today_date)
    } else {
        HomeDocIcon::from_doc(doc, &state.today_date)
    };
    HomeRow {
        id,
        title: doc.display_title(state.locale()),
        depth,
        action: HomeRowAction::OpenDoc(doc.id.clone(), origin, icon, expanded),
    }
}

pub(super) fn append_branch(
    rows: &mut Vec<Arc<HomeRow>>,
    state: &MobileAppState,
    forest: &FolderForestState,
    parent: &HomeRow,
    ancestors: &[String],
) {
    let mut ancestors: HashSet<String> = ancestors.iter().cloned().collect();
    let mut stack = vec![(
        branch_children(state, forest, parent, &ancestors).into_iter(),
        None,
    )];
    while let Some((children, _)) = stack.last_mut() {
        if let Some(child) = children.next() {
            let grandchildren = branch_children(state, forest, &child, &ancestors);
            let doc_id = match &child.action {
                HomeRowAction::OpenDoc(doc_id, _, _, Some(true)) => Some(doc_id.clone()),
                _ => None,
            };
            rows.push(Arc::new(child));
            if !grandchildren.is_empty() {
                ancestors.extend(doc_id.iter().cloned());
                stack.push((grandchildren.into_iter(), doc_id));
            }
        } else if let Some((_, Some(doc_id))) = stack.pop() {
            ancestors.remove(&doc_id);
        }
    }
}

fn branch_children(
    state: &MobileAppState,
    forest: &FolderForestState,
    parent: &HomeRow,
    ancestors: &HashSet<String>,
) -> Vec<HomeRow> {
    let depth = parent.depth + 1;
    match &parent.action {
        HomeRowAction::Section(section, true) => section_children(state, forest, *section),
        HomeRowAction::Folder(folder, expanded) => {
            let mut rows = Vec::new();
            if *expanded && let FolderForestState::Ready(forest) = forest {
                rows.extend(folder_children(
                    state,
                    forest,
                    Some(folder),
                    Some(&parent.id),
                    depth,
                ));
                if state.home_workspace_is_writable() {
                    rows.push(add_row(
                        state,
                        &parent.id,
                        depth,
                        HomeAdd::Folder(folder.clone()),
                    ));
                }
            }
            rows
        }
        HomeRowAction::OpenDoc(doc_id, _, _, Some(true))
            if state.active_workspace().outbound_refs_are_ready(doc_id) =>
        {
            let mut rows: Vec<_> = state
                .outgoing_link_targets(doc_id)
                .into_iter()
                .map(|doc| {
                    doc_row(
                        state,
                        format!("{}/doc-{}", parent.id, path_component(&doc.id)),
                        doc,
                        depth,
                        Origin::Direct(DirectKind::Home),
                        ancestors.contains(&doc.id),
                        true,
                    )
                })
                .collect();
            let add = HomeAdd::LinkedDoc(doc_id.clone());
            if add.permitted(state) {
                rows.push(add_row(state, &parent.id, depth, add));
            }
            rows
        }
        _ => Vec::new(),
    }
}

pub(crate) fn path_component(id: &str) -> String {
    id.replace('%', "%25")
        .replace('/', "%2F")
        .replace('.', "%2E")
        .replace(':', "%3A")
}

pub(crate) fn home_expansion_is_valid(
    state: &MobileAppState,
    forest: &FolderForestState,
    id: &str,
) -> bool {
    fn decode(id: &str) -> String {
        id.replace("%2F", "/")
            .replace("%2E", ".")
            .replace("%3A", ":")
            .replace("%25", "%")
    }

    let FolderForestState::Ready(forest) = forest else {
        // The root and its navigation tables have yet to reach the shell.
        return true;
    };
    let ws = state.active_workspace();
    let mut path = id.split('/');
    let Some(root) = path.next() else {
        return false;
    };
    let mut folder = None;
    let mut doc = None;
    if let Some(id) = root.strip_prefix("mobile.home.folder.") {
        return path.next().is_none() && forest.folder_chain(&decode(id)).is_some();
    } else if let Some(id) = root.strip_prefix("mobile.home.placement.") {
        doc = forest
            .placement_by_link(&decode(id))
            .map(|link| link.doc_id.clone());
        if doc.is_none() {
            return false;
        }
    } else if let Some(id) = root.strip_prefix("mobile.home.fav.folder:") {
        let id = decode(id);
        if !ws.is_favorite_target(&FavoriteRef::new(FavoriteKind::Folder, &id))
            || forest.folder_chain(&id).is_none()
        {
            return false;
        }
        folder = Some(id);
    } else if let Some(id) = root.strip_prefix("mobile.home.fav.") {
        let id = decode(id);
        if !ws.is_favorite_target(&FavoriteRef::new(FavoriteKind::Doc, &id)) {
            return false;
        }
        doc = Some(id);
    } else {
        return false;
    }

    for child in path {
        if let Some(parent) = folder.as_deref() {
            if let Some(id) = child.strip_prefix("folder-").map(decode) {
                if forest
                    .folder_chain(&id)
                    .and_then(|chain| chain.iter().rev().nth(1))
                    .is_none_or(|segment| segment.folder_id != parent)
                {
                    return false;
                }
                folder = Some(id);
                continue;
            }
            let Some(link) = child
                .strip_prefix("placement-")
                .and_then(|id| forest.placement_by_link(&decode(id)))
                .filter(|link| {
                    link.ancestors
                        .last()
                        .is_some_and(|segment| segment.folder_id == parent)
                })
            else {
                return false;
            };
            doc = Some(link.doc_id.clone());
            folder = None;
            continue;
        }
        let Some(parent) = doc
            .as_deref()
            .and_then(|id| ws.doc(id))
            .filter(|doc| !doc.trashed)
        else {
            return false;
        };
        let Some(target) = child.strip_prefix("doc-").map(decode) else {
            return false;
        };
        let refs_known = ws.outbound_refs_are_ready(&parent.id);
        if refs_known
            && !parent
                .outgoing_edges
                .iter()
                .any(|edge| edge.target_doc_id == target)
        {
            return false;
        }
        doc = Some(target);
    }

    folder.is_some()
        || doc
            .as_deref()
            .and_then(|id| ws.doc(id))
            .is_some_and(|doc| !doc.trashed)
}

fn favorite_rows(state: &MobileAppState, forest: &FolderForestState) -> Vec<HomeRow> {
    let mut rows = Vec::new();
    let ws = state.active_workspace();
    let favorite_doc_row = |doc: &MobileDocRecord| {
        doc_row(
            state,
            format!("mobile.home.fav.{}", path_component(&doc.id)),
            doc,
            0,
            Origin::Direct(DirectKind::Home),
            false,
            false,
        )
    };
    let Some(records) = &ws.favorite_records else {
        rows.extend(
            ws.docs()
                .iter()
                .filter(|doc| doc.is_favorite && !doc.trashed)
                .map(favorite_doc_row),
        );
        return rows;
    };

    for record in records {
        let target = &record.target;
        let id = &target.id;
        let row_id = || {
            format!(
                "mobile.home.fav.{}:{}",
                target.kind.as_str(),
                path_component(id)
            )
        };
        let (title, destination) = match target.kind {
            FavoriteKind::Doc => {
                if let Some(doc) = ws.doc(id).filter(|doc| !doc.trashed) {
                    rows.push(favorite_doc_row(doc));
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
                let row_id = row_id();
                rows.push(HomeRow {
                    title: folder.name.clone(),
                    depth: 0,
                    action: HomeRowAction::Folder(
                        id.clone(),
                        state.home.expansion.overrides.contains_key(&row_id),
                    ),
                    id: row_id,
                });
                continue;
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
                    id: row_id(),
                    title: name.clone(),
                    depth: 0,
                    action: HomeRowAction::Tag(id.clone(), ws.tag_colors.get(id).cloned()),
                });
                continue;
            }
        };
        rows.push(HomeRow {
            id: row_id(),
            title: title.clone(),
            depth: 0,
            action: HomeRowAction::Navigate(destination),
        });
    }
    rows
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

fn folder_children(
    state: &MobileAppState,
    forest: &FolderForest,
    folder: Option<&str>,
    path: Option<&str>,
    depth: usize,
) -> Vec<HomeRow> {
    let mut children: Vec<_> = forest
        .child_folders(folder)
        .into_iter()
        .map(OrganizeItem::Folder)
        .collect();
    let links = match folder {
        Some(folder) => forest.doc_links_in_folder(folder),
        None => forest.root_doc_links().collect(),
    };
    children.extend(links.into_iter().filter_map(|link| {
        state
            .doc_by_id(&link.doc_id)
            .filter(|doc| !doc.trashed)
            .map(|doc| OrganizeItem::Doc(link, doc))
    }));
    children.sort_unstable_by(|a, b| a.position().cmp(&b.position()));
    let favorite = path.is_some_and(|id| id.starts_with("mobile.home.fav."));
    let child_id = |kind, key| {
        let key = path_component(key);
        if let Some(path) = path.filter(|_| favorite) {
            format!("{path}/{kind}-{key}")
        } else {
            format!("mobile.home.{kind}.{key}")
        }
    };
    children
        .into_iter()
        .map(|item| match item {
            OrganizeItem::Folder(folder) => {
                let id = child_id("folder", &folder.id);
                let expanded = favorite == state.home.expansion.overrides.contains_key(&id);
                HomeRow {
                    id,
                    title: folder.data.clone(),
                    depth,
                    action: HomeRowAction::Folder(folder.id.clone(), expanded),
                }
            }
            OrganizeItem::Doc(link, doc) => doc_row(
                state,
                child_id("placement", &link.link_id),
                doc,
                depth,
                Origin::Placement {
                    link_id: link.link_id.clone(),
                },
                false,
                false,
            ),
        })
        .collect()
}

pub(crate) fn refresh_home_branch(state: &mut MobileAppState, id: &str) {
    let forest = state.forest_state();
    let ws = state.active_workspace();
    let mut slot = ws
        .derived
        .home
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let Some((key, model)) = slot.as_mut() else {
        return;
    };
    let model = Arc::make_mut(model);
    key.home_rev = state.home.revision;
    if id == HomeSection::Recent.id() {
        model.recent_expanded = !state
            .home
            .expansion
            .collapsed_sections
            .contains(&HomeSection::Recent);
        return;
    }
    let Some(index) = model.rows.iter().position(|row| row.id == id) else {
        return;
    };
    let is_section = matches!(model.rows[index].action, HomeRowAction::Section(..));
    let depth = model.rows[index].depth;
    let start = index + 1;
    let end = start
        + model.rows[start..]
            .iter()
            .take_while(|row| {
                if is_section {
                    !matches!(row.action, HomeRowAction::Section(..))
                } else {
                    row.depth > depth
                }
            })
            .count();

    let mut ancestors = Vec::new();
    let mut ancestor_depth = depth;
    for row in model.rows[..index]
        .iter()
        .rev()
        .take_while(|row| !matches!(row.action, HomeRowAction::Section(..)))
    {
        if row.depth < ancestor_depth {
            ancestor_depth = row.depth;
            if let HomeRowAction::OpenDoc(doc_id, ..) = &row.action {
                ancestors.push(doc_id.clone());
            }
        }
        if ancestor_depth == 0 {
            break;
        }
    }
    let row = Arc::make_mut(&mut model.rows[index]);
    match &mut row.action {
        HomeRowAction::Section(section, expanded) => {
            *expanded = !state.home.expansion.collapsed_sections.contains(section);
        }
        HomeRowAction::Folder(_, expanded) => {
            *expanded = id.starts_with("mobile.home.fav.")
                == state.home.expansion.overrides.contains_key(id);
        }
        HomeRowAction::OpenDoc(doc_id, _, _, Some(expanded)) => {
            *expanded = state.home.expansion.overrides.contains_key(id);
            ancestors.push(doc_id.clone());
        }
        _ => return,
    }
    let mut replacement = Vec::new();
    append_branch(&mut replacement, state, &forest, row, &ancestors);
    model.rows.splice(start..end, replacement);
    // The virtual list stores scalar offsets. Row data outside the edited branch stays shared.
    model.metrics =
        ui_kit::VirtualList::variable(model.rows.iter().map(|row| row.height()).collect());
}
