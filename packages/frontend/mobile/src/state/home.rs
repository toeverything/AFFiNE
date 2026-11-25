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
    /// toolbar of the page editor are down, and the immersive chrome is not hidden.
    pub(crate) fn shows_tabbar(&self, width: f32, height: f32, keyboard: bool) -> bool {
        let toolbar = matches!(self.route, MobileRoute::Page(_))
            && self.page_session.keyboard_toolbar_visible;
        self.route.shows_tabbar(keyboard || toolbar) && !self.page_chrome_hidden(width, height)
    }
}

pub(crate) struct HomeCopy {
    pub(crate) quick_search: &'static str,
    pub(crate) recent: &'static str,
    pub(crate) organize: &'static str,
    pub(crate) no_favorites: &'static str,
    pub(crate) no_folders: &'static str,
    pub(crate) no_collections: &'static str,
    pub(crate) no_tags: &'static str,
    pub(crate) loading_folders: &'static str,
    pub(crate) empty_doc: &'static str,
}

pub(crate) fn home_copy(locale: crate::strings::MobileLocale) -> &'static HomeCopy {
    use crate::strings::MobileLocale;

    match locale {
        MobileLocale::En | MobileLocale::RtlFallback => &HomeCopy {
            quick_search: "Quick search",
            recent: "Recent",
            organize: "Organize",
            no_favorites: "Star a page to add it here",
            no_folders: "No folders yet",
            no_collections: "No collections yet",
            no_tags: "No tags yet",
            loading_folders: "Loading folders…",
            empty_doc: "Empty",
        },
        MobileLocale::ZhHans => &HomeCopy {
            quick_search: "快速搜索",
            recent: "最近",
            organize: "文件夹",
            no_favorites: "收藏文档后会显示在这里",
            no_folders: "暂无文件夹",
            no_collections: "暂无集合",
            no_tags: "暂无标签",
            loading_folders: "正在加载文件夹…",
            empty_doc: "空文档",
        },
        MobileLocale::Ar => &HomeCopy {
            quick_search: "بحث سريع",
            recent: "الأخيرة",
            organize: "تنظيم",
            no_favorites: "أضف صفحة إلى المفضلة لتظهر هنا",
            no_folders: "لا توجد مجلدات بعد",
            no_collections: "لا توجد مجموعات بعد",
            no_tags: "لا توجد وسوم بعد",
            loading_folders: "جارٍ تحميل المجلدات…",
            empty_doc: "فارغ",
        },
    }
}
