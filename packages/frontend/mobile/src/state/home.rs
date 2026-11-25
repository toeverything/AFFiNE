//! Home navigation and collapse state.

use std::collections::{BTreeMap, BTreeSet, HashMap};

#[cfg(not(target_arch = "wasm32"))]
use std::path::PathBuf;

use affine_client::{AccountAccess, DirectKind, NavTarget, Origin, Scope, WorkspaceSyncStatus};
use affine_store::{AccountScope, CanonicalOrigin};
use serde::{Deserialize, Serialize};

use crate::home_model::{
    HomeRow, HomeRowAction, HomeSection, home_expansion_is_valid, home_model, refresh_home_branch,
};

use super::{MobileAppState, MobileRoute};

pub(crate) const TAB_BAR_HEIGHT: f32 = if cfg!(target_os = "android") {
    62.0
} else {
    49.0
};
pub(crate) const NEW_PAGE_ID: &str = "mobile.tab.new_page";

const HOME_EXPANSION_LIMIT: usize = 512;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct HomeExpansion {
    pub(crate) collapsed_sections: BTreeSet<HomeSection>,
    pub(crate) overrides: BTreeMap<String, u64>,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct HomeState {
    pub(crate) expansion: HomeExpansion,
    saved_expansions: HashMap<Scope, HomeExpansion>,
    expansion_scope: Option<Scope>,
    #[cfg(not(target_arch = "wasm32"))]
    expansion_dir: Option<PathBuf>,
    pub(crate) recent_scroll_x: f32,
    pub(crate) revision: u64,
    pub(crate) explorer_action_doc: Option<String>,
    pub(crate) write_binding: Option<(String, Option<AccountScope>)>,
}

impl HomeExpansion {
    fn trim(&mut self) -> bool {
        let mut evicted = false;
        while self.overrides.len() > HOME_EXPANSION_LIMIT {
            let Some((oldest, _)) = self.overrides.iter().min_by_key(|(id, age)| (*age, *id))
            else {
                break;
            };
            let oldest = oldest.clone();
            self.overrides.remove(&oldest);
            evicted = true;
        }
        evicted
    }

    fn toggle(&mut self, id: &str) -> bool {
        if self.overrides.remove(id).is_none() {
            let order = self
                .overrides
                .values()
                .copied()
                .max()
                .unwrap_or(0)
                .saturating_add(1);
            self.overrides.insert(id.to_owned(), order);
        }
        self.trim()
    }
}

impl HomeState {
    pub(crate) fn switch_workspace(&mut self, scope: &Scope) {
        if self.expansion_scope.as_ref() == Some(scope) {
            return;
        }
        self.expansion_scope = Some(scope.clone());
        self.expansion = self.saved(scope);
        self.expansion.trim();
        self.revision = super::workspace::next_revision();
        self.recent_scroll_x = 0.0;
        self.explorer_action_doc = None;
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn bind_expansion_dir(&mut self, scope: &Scope, dir: PathBuf) {
        self.expansion_dir = Some(dir);
        self.expansion_scope = None;
        self.switch_workspace(scope);
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn bucket_path(&self, scope: &Scope) -> Option<PathBuf> {
        let key = serde_json::to_string(scope).ok()?;
        let id = affine_store::workspace_db::derive_page_id_for_op("mobile-home-expansions", &key);
        Some(self.expansion_dir.as_ref()?.join(format!("{id}.json")))
    }

    fn saved(&self, scope: &Scope) -> HomeExpansion {
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(path) = self.bucket_path(scope) {
            return std::fs::read(path)
                .ok()
                .and_then(|bytes| serde_json::from_slice::<(Scope, HomeExpansion)>(&bytes).ok())
                .filter(|(saved, _)| saved == scope)
                .map(|(_, expansion)| expansion)
                .unwrap_or_default();
        }
        self.saved_expansions
            .get(scope)
            .cloned()
            .unwrap_or_default()
    }

    fn write(&mut self, scope: &Scope) {
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(path) = self.bucket_path(scope) {
            if let (Some(parent), Ok(bytes)) =
                (path.parent(), serde_json::to_vec(&(scope, &self.expansion)))
                && std::fs::create_dir_all(parent).is_ok()
            {
                let tmp =
                    path.with_extension(format!("{}.{}.tmp", std::process::id(), self.revision));
                if std::fs::write(&tmp, bytes).is_ok() && std::fs::rename(&tmp, path).is_err() {
                    let _ = std::fs::remove_file(tmp);
                }
            }
            return;
        }
        self.saved_expansions
            .insert(scope.clone(), self.expansion.clone());
    }

    pub(crate) fn discard_expansions(
        &mut self,
        account: &AccountScope,
        workspace_id: Option<&str>,
    ) {
        let matches = |scope: &Scope| {
            scope.account_id == account.user_id
                && workspace_id.is_none_or(|id| id == scope.workspace_id)
                && CanonicalOrigin::parse(&scope.server_endpoint)
                    .is_ok_and(|origin| origin == account.origin)
        };
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(dir) = self.expansion_dir.as_ref()
            && let Ok(entries) = std::fs::read_dir(dir)
        {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.extension().is_some_and(|ext| ext == "json")
                    && entry.file_type().is_ok_and(|kind| kind.is_file())
                    && std::fs::read(&path)
                        .ok()
                        .and_then(|bytes| {
                            serde_json::from_slice::<(Scope, serde::de::IgnoredAny)>(&bytes).ok()
                        })
                        .is_some_and(|(scope, _)| matches(&scope))
                {
                    let _ = std::fs::remove_file(path);
                }
            }
        }
        self.saved_expansions.retain(|scope, _| !matches(scope));
        if self.expansion_scope.as_ref().is_some_and(matches) {
            self.expansion_scope = None;
            self.expansion = HomeExpansion::default();
            self.revision = super::workspace::next_revision();
        }
    }
}

impl MobileAppState {
    fn home_scope_is_available(&self) -> bool {
        let ws = self.active_workspace();
        ws.sync_status != WorkspaceSyncStatus::PermissionRevoked
            && (!ws.summary.is_cloud
                || super::workspace_account_scope(ws).is_some_and(|account| {
                    !self
                        .cloud
                        .is_workspace_sealed(&account, &ws.scope.workspace_id)
                        && matches!(
                            self.cloud.effective_access(&account),
                            AccountAccess::Active | AccountAccess::ReauthRequired
                        )
                }))
    }

    pub(crate) fn persist_home_expansion(&mut self) {
        if !self.home_scope_is_available() {
            return;
        }
        let scope = self.active_workspace().scope.clone();
        if self
            .home
            .expansion_scope
            .as_ref()
            .is_some_and(|saved| saved != &scope)
        {
            return;
        }
        let forest = self.forest_state();
        let invalid: Vec<_> = self
            .home
            .expansion
            .overrides
            .keys()
            .filter(|id| !home_expansion_is_valid(self, &forest, id))
            .cloned()
            .collect();
        if !invalid.is_empty() {
            for id in invalid {
                self.home.expansion.overrides.remove(&id);
            }
            self.home.revision = super::workspace::next_revision();
        }
        self.home.expansion_scope = Some(scope.clone());
        self.home.write(&scope);
    }

    pub(crate) fn home_workspace_is_writable(&self) -> bool {
        let ws = self.active_workspace();
        if self.active_workspace_read_only() || !self.home_scope_is_available() {
            return false;
        }
        let account = super::workspace_account_scope(ws);
        match &self.home.write_binding {
            Some((workspace_id, bound_account)) => {
                workspace_id == &ws.scope.workspace_id && bound_account == &account
            }
            None => !ws.store_backed && account.is_none(),
        }
    }

    pub(crate) fn toggle_home_section(&mut self, section: HomeSection) {
        let _ = home_model(self);
        toggle(&mut self.home.expansion.collapsed_sections, &section);
        self.home_changed(section.id());
    }

    pub(crate) fn toggle_home_folder(&mut self, id: &str) {
        self.toggle_home_override(&format!(
            "mobile.home.folder.{}",
            crate::home_model::path_component(id)
        ));
    }

    pub(crate) fn toggle_home_disclosure(&mut self, row: &HomeRow) -> bool {
        match &row.action {
            HomeRowAction::Folder(id, _) if !row.id.starts_with("mobile.home.fav.") => {
                self.toggle_home_folder(id);
                true
            }
            HomeRowAction::OpenDoc(_, _, _, Some(_)) | HomeRowAction::Folder(..) => {
                self.toggle_home_override(&row.id);
                true
            }
            _ => false,
        }
    }

    fn toggle_home_override(&mut self, id: &str) {
        let _ = home_model(self);
        if self.home.expansion.toggle(id) {
            self.home.revision = super::workspace::next_revision();
        } else {
            self.home_changed(id);
        }
    }

    fn home_changed(&mut self, row_id: &str) {
        self.home.revision = super::workspace::next_revision();
        refresh_home_branch(self, row_id);
    }

    pub(crate) fn open_home_search(&mut self) {
        self.navigate_target(NavTarget::Search, Origin::Direct(DirectKind::Home));
    }

    /// Whether the tab bar shows: the route has one, the software keyboard and the keyboard
    /// toolbar of the page editor are down, no contributed overlay hides it, and the immersive
    /// chrome is not hidden.
    pub(crate) fn shows_tabbar(&self, width: f32, height: f32, keyboard: bool) -> bool {
        let contrib_sheet_visible = self.active_sheet == super::MobileSheet::Contributed
            || self.closing_sheet == Some(super::MobileSheet::Contributed);
        if contrib_sheet_visible {
            if self.contrib_sheet_presentation.hides_tabbar() {
                return false;
            }
            if matches!(
                self.contrib_sheet_presentation,
                crate::contributions::ContributedPresentation::BottomDock { .. }
            ) && matches!(self.route, MobileRoute::Page(_))
            {
                return false;
            }
        }
        let toolbar = matches!(self.route, MobileRoute::Page(_))
            && self.page_session.keyboard_toolbar_visible;
        self.route.shows_tabbar(keyboard || toolbar) && !self.page_chrome_hidden(width, height)
    }
}

fn toggle<T: Ord + Clone>(entries: &mut BTreeSet<T>, entry: &T) {
    if !entries.remove(entry) {
        entries.insert(entry.clone());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn home_expansion_evicts_the_oldest_override() {
        let mut expansion = HomeExpansion::default();
        for index in 0..=HOME_EXPANSION_LIMIT {
            assert_eq!(
                expansion.toggle(&format!("row-{index}")),
                index == HOME_EXPANSION_LIMIT
            );
        }
        assert_eq!(expansion.overrides.len(), HOME_EXPANSION_LIMIT);
        assert!(!expansion.overrides.contains_key("row-0"));
        assert!(
            expansion
                .overrides
                .contains_key(&format!("row-{HOME_EXPANSION_LIMIT}"))
        );
    }
}
