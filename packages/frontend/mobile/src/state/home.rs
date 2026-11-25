//! Home navigation and collapse state.

use std::collections::BTreeSet;

use affine_client::{DirectKind, NavTarget, Origin};

use crate::home_model::HomeSection;

use super::{MobileAppState, MobileRoute};

pub(crate) const TAB_BAR_HEIGHT: f32 = if cfg!(target_os = "android") {
    62.0
} else {
    49.0
};
pub(crate) const NEW_PAGE_ID: &str = "mobile.tab.new_page";

#[derive(Clone, Debug, Default)]
pub(crate) struct HomeState {
    pub(crate) collapsed_sections: BTreeSet<HomeSection>,
    pub(crate) collapsed_folders: BTreeSet<String>,
    pub(crate) recent_scroll_x: f32,
    pub(crate) revision: u64,
    pub(crate) explorer_action_doc: Option<String>,
}

impl MobileAppState {
    pub(crate) fn toggle_home_section(&mut self, section: HomeSection) {
        if !self.home.collapsed_sections.remove(&section) {
            self.home.collapsed_sections.insert(section);
        }
        self.home.revision = super::workspace::next_revision();
    }

    pub(crate) fn toggle_home_folder(&mut self, id: &str) {
        if !self.home.collapsed_folders.remove(id) {
            self.home.collapsed_folders.insert(id.to_string());
        }
        self.home.revision = super::workspace::next_revision();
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
