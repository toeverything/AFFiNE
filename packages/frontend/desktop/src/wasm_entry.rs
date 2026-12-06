//! Web Desktop shell mounting and host configuration.

use std::collections::BTreeMap;

use affine_client::WorkspaceSession;
use affine_store::directory::DocMode;
use ui_tokens::ThemeMode;

use crate::{
    split_view::{DesktopRoute, DocViewMode, SplitLayout},
    state::{EditorFontPreferences, ThemePreference},
    workbench::{BlockReveal, DesktopAppState, StoredWorkspaces},
};

/// Configuration parsed from host query parameters or host bridge for Web Desktop boot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WebDesktopMountOptions {
    pub theme: ThemeMode,
    pub theme_preference: ThemePreference,
    pub default_doc_mode: DocMode,
    pub editor_font: EditorFontPreferences,
    pub initial_workspace_id: Option<String>,
    pub initial_doc_id: Option<String>,
    pub initial_tag_id: Option<String>,
    pub initial_collection_id: Option<String>,
    pub initial_doc_mode: Option<DocMode>,
    pub initial_block_ids: Vec<String>,
    pub initial_element_ids: Vec<String>,
    pub split_view: bool,
    pub initial_sign_in_intent: Option<WebDesktopSignInIntent>,
    pub oauth_error: Option<String>,
    pub deep_link_client: Option<String>,
    pub today_date: String,
    /// The app tabs that the local store kept, as JSON by workspace ID.
    pub saved_tabs: BTreeMap<String, String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WebDesktopSignInIntent {
    pub email: Option<String>,
    pub provider: Option<String>,
    pub redirect_path: Option<String>,
}

impl Default for WebDesktopMountOptions {
    fn default() -> Self {
        Self {
            theme: ThemeMode::Light,
            theme_preference: ThemePreference::System,
            default_doc_mode: DocMode::Page,
            editor_font: EditorFontPreferences::default(),
            initial_workspace_id: None,
            initial_doc_id: None,
            initial_tag_id: None,
            initial_collection_id: None,
            initial_doc_mode: None,
            initial_block_ids: Vec::new(),
            initial_element_ids: Vec::new(),
            split_view: false,
            initial_sign_in_intent: None,
            oauth_error: None,
            deep_link_client: None,
            today_date: "2026-11-28".to_string(),
            saved_tabs: BTreeMap::new(),
        }
    }
}

impl WebDesktopMountOptions {
    /// Read persisted editor font preferences from key-value storage.
    pub fn editor_font_from_storage(
        mut get: impl FnMut(&str) -> Option<String>,
    ) -> EditorFontPreferences {
        let mut font = EditorFontPreferences::default();
        if let Some(style) = get(EDITOR_FONT_STYLE_KEY) {
            font.style = playground::EditorFontStyle::from_key(&style);
        }
        if let Some(size) = get(EDITOR_FONT_SIZE_KEY).and_then(|value| value.parse().ok()) {
            font.set_size(size);
        }
        font
    }

    /// Build a ready-to-render [`DesktopAppState`] from mount options.
    ///
    /// With `stored` workspaces, opens the workspaces they hold (and seeds the ones they do
    /// not) and returns the session that writes each workspace. Without them, seeds the
    /// showcase in memory only.
    pub fn build_state(
        &self,
        stored: Option<&StoredWorkspaces>,
        now_ms: i64,
    ) -> anyhow::Result<(DesktopAppState, Vec<(String, WorkspaceSession)>)> {
        let (mut state, sessions) = match stored {
            Some(stored) => {
                DesktopAppState::open_local(stored, self.theme, &self.today_date, now_ms)?
            }
            None => (
                DesktopAppState::seed_showcase(self.theme, &self.today_date),
                Vec::new(),
            ),
        };
        state.default_doc_mode = self.default_doc_mode;
        state.editor_font = self.editor_font;
        state.set_theme_preference(self.theme_preference);
        if let Some(index) = self
            .initial_workspace_id
            .as_ref()
            .and_then(|id| state.store.workspaces.iter().position(|ws| &ws.id == id))
        {
            state.switch_workspace(index);
        }
        let pane = state.split.active();
        if pane
            .active_route()
            .doc_id()
            .is_some_and(|id| state.store.get_doc(id).is_none_or(|doc| doc.meta.trashed))
            && let Some(entry) = pane.history.current()
        {
            let (route, mode) = state.store.visible_docs().first().map_or(
                (DesktopRoute::AllDocs, DocViewMode::Page),
                |doc| {
                    let mode = match doc.default_mode {
                        DocMode::Page => DocViewMode::Page,
                        DocMode::Edgeless => DocViewMode::Edgeless,
                    };
                    (DesktopRoute::Doc(doc.id.clone()), mode)
                },
            );
            state.split = SplitLayout::single(entry.scope.clone(), route, mode);
        }
        // The kept tabs open first, then the route and the split view of the URL.
        state.restore_saved_tabs(|id| self.saved_tabs.get(id).cloned());
        state.split.local_tabs_loaded = true;
        // A route in the URL belongs to the URL's workspace: never open it in another one.
        let workspace_matched = self
            .initial_workspace_id
            .as_ref()
            .is_none_or(|id| *id == state.store.active_workspace().id);
        let requested = |id: &Option<String>| id.clone().filter(|_| workspace_matched);
        if let Some(doc_id) = self
            .initial_doc_id
            .as_deref()
            .filter(|id| workspace_matched && state.is_openable_doc(id))
        {
            self.open_initial_doc(&mut state, doc_id, self.has_initial_selection());
        } else {
            if let Some(tag_id) = requested(&self.initial_tag_id)
                && state.store.views().tag(&tag_id).is_some()
            {
                state.navigate_active_pane(DesktopRoute::Tag(tag_id));
            } else if let Some(collection_id) = requested(&self.initial_collection_id)
                && state
                    .store
                    .collections
                    .iter()
                    .any(|collection| collection.id == collection_id)
            {
                state.navigate_active_pane(DesktopRoute::Collection(collection_id));
            }
            if self.split_view
                && self.initial_doc_id.is_none()
                && let Some(doc_id) = state
                    .split
                    .active()
                    .active_route()
                    .doc_id()
                    .map(str::to_owned)
                && state.is_openable_doc(&doc_id)
            {
                self.open_initial_doc(&mut state, &doc_id, false);
            }
        }
        Ok((state, sessions))
    }

    fn open_initial_doc(&self, state: &mut DesktopAppState, doc_id: &str, reveal: bool) {
        let Some(default_mode) = state.openable_doc_mode(doc_id) else {
            return;
        };
        let preferred = match self.initial_doc_mode {
            Some(DocMode::Page) => Some(DocViewMode::Page),
            Some(DocMode::Edgeless) => Some(DocViewMode::Edgeless),
            None => reveal.then_some(DocViewMode::Page),
        };
        let route = DesktopRoute::Doc(doc_id.to_owned());
        let scope = state.current_scope();
        let split = &mut state.split;
        if !self.split_view {
            let mode = preferred
                .or_else(|| (split.active().active_route() != &route).then_some(default_mode));
            split.active_mut().navigate(scope, route, mode);
            return;
        }

        if let [left, right] = split.panes.as_slice()
            && left.active_route() == &route
            && right.active_route() == &route
            && left.active_mode() != right.active_mode()
        {
            if let Some(mode) = preferred {
                split.focus_pane(usize::from(right.active_mode() == mode));
            }
        } else {
            split.replace_active_split(scope, route, preferred.unwrap_or(default_mode));
            if preferred.is_some() {
                split.focus_pane(0);
            }
        }
    }

    fn has_initial_selection(&self) -> bool {
        !self.initial_block_ids.is_empty()
            || (self.initial_doc_mode == Some(DocMode::Edgeless)
                && !self.initial_element_ids.is_empty())
    }

    fn initial_block_target<'a>(
        &'a self,
        state: &'a DesktopAppState,
    ) -> Option<(&'a str, &'a str)> {
        let workspace = &state.store.active_workspace().id;
        let doc = self.initial_doc_id.as_deref()?;
        (self.has_initial_selection()
            && self
                .initial_workspace_id
                .as_ref()
                .is_none_or(|id| id == workspace)
            && state.split.active().active_route().doc_id() == Some(doc))
        .then_some((workspace.as_str(), doc))
    }

    /// Mount a shell and queue the selection from the initial link.
    pub fn mount_shell(
        &self,
        state: DesktopAppState,
        cx: &mut ui::Context<crate::DesktopShellView>,
    ) -> crate::DesktopShellView {
        let mut shell = crate::DesktopShellView::new(state, cx);
        if let Some(intent) = &self.initial_sign_in_intent {
            shell.apply_sign_in_intent(None, intent, self.oauth_error.as_deref(), cx);
        }
        if let Some((workspace, doc)) = self.initial_block_target(&shell.state) {
            let reveal = if self.initial_doc_mode == Some(DocMode::Edgeless) {
                BlockReveal::Edgeless {
                    block_ids: self.initial_block_ids.clone(),
                    element_ids: self.initial_element_ids.clone(),
                }
            } else {
                BlockReveal::Page(self.initial_block_ids.clone())
            };
            shell.queue_block_reveal(workspace.to_owned(), doc.to_owned(), reveal);
        }
        shell
    }
}

const EDITOR_FONT_STYLE_KEY: &str = "affine.desktop.editorFontStyle";
const EDITOR_FONT_SIZE_KEY: &str = "affine.desktop.editorFontSize";

pub(crate) fn save_editor_font(before: EditorFontPreferences, font: EditorFontPreferences) {
    #[cfg(not(target_arch = "wasm32"))]
    let _ = (before, font);
    #[cfg(target_arch = "wasm32")]
    {
        if before.style != font.style {
            web_local_storage_set(EDITOR_FONT_STYLE_KEY, font.style.as_key());
        }
        if before.size() != font.size() {
            web_local_storage_set(EDITOR_FONT_SIZE_KEY, &font.size().to_string());
        }
    }
}

/// Register a fetched static font payload before calling [`wasm_desktop_main`].
#[cfg(target_arch = "wasm32")]
#[wasm_bindgen::prelude::wasm_bindgen]
pub fn register_web_desktop_font(bytes: Vec<u8>) -> Result<(), wasm_bindgen::JsError> {
    blocksuite_editor::theme::register_web_font_bytes(bytes)
        .map_err(|err| wasm_bindgen::JsError::new(&format!("{err:#}")))
}

#[cfg(target_arch = "wasm32")]
mod web_store {
    use std::{cell::RefCell, sync::Arc};

    use wasm_bindgen::prelude::wasm_bindgen;

    use crate::{
        split_view::DesktopRoute,
        workbench::{LocalDocStore, StoredWorkspaces},
    };

    #[wasm_bindgen]
    extern "C" {
        /// Host document store of the Web Desktop workspaces (`desktop/start.js`).
        pub type WebDesktopStore;

        #[wasm_bindgen(method, js_name = docIds)]
        fn doc_ids(this: &WebDesktopStore, workspace_id: &str) -> Vec<String>;

        #[wasm_bindgen(method, js_name = docFrames)]
        fn doc_frames(
            this: &WebDesktopStore,
            workspace_id: &str,
            doc_id: &str,
        ) -> Vec<js_sys::Uint8Array>;

        // The host retains the bytes until its next microtask.
        #[wasm_bindgen(method, js_name = pushUpdate)]
        fn push_update(this: &WebDesktopStore, workspace_id: &str, doc_id: &str, update: Vec<u8>);

        #[wasm_bindgen(method, js_name = deleteDoc)]
        fn delete_doc(this: &WebDesktopStore, workspace_id: &str, doc_id: &str);

        #[wasm_bindgen(method, js_name = blobIds)]
        fn blob_ids(this: &WebDesktopStore, workspace_id: &str) -> Vec<String>;

        #[wasm_bindgen(method, js_name = blobBytes)]
        fn blob_bytes(
            this: &WebDesktopStore,
            workspace_id: &str,
            blob_id: &str,
        ) -> js_sys::Uint8Array;

        #[wasm_bindgen(method, js_name = putBlob)]
        fn put_blob(this: &WebDesktopStore, workspace_id: &str, blob_id: &str, bytes: Vec<u8>);

        #[wasm_bindgen(method, js_name = retryBlobWrites)]
        fn retry_blob_writes(this: &WebDesktopStore);

        #[wasm_bindgen(method, js_name = setRoute)]
        fn set_route(
            this: &WebDesktopStore,
            workspace_id: &str,
            doc_id: Option<String>,
            tag_id: Option<String>,
            collection_id: Option<String>,
        );

        #[wasm_bindgen(method, js_name = reportError)]
        pub fn report_error(this: &WebDesktopStore, message: &str);

        #[wasm_bindgen(method, catch, js_name = deleteWorkspace)]
        fn delete_workspace(
            this: &WebDesktopStore,
            workspace_id: &str,
        ) -> Result<(), wasm_bindgen::JsValue>;
    }

    thread_local! {
        static BOUND: RefCell<Option<Box<dyn Fn()>>> = const { RefCell::new(None) };
    }

    /// Keep the callback for [`flush_web_desktop`].
    pub fn keep_bound(flush: impl Fn() + 'static) {
        BOUND.with(|bound| *bound.borrow_mut() = Some(Box::new(flush)));
    }

    /// Write every queued change of the Web Desktop workspaces to the host store now. The
    /// host calls this before its page is hidden or unloaded.
    #[wasm_bindgen]
    pub fn flush_web_desktop() {
        BOUND.with(|bound| {
            if let Some(flush) = &*bound.borrow() {
                flush();
            }
        });
    }

    const WORKSPACE_REGISTRY_KEY: &str = "affine.desktop.workspaceRegistry";

    impl WebDesktopStore {
        /// The update frames that the store held at startup for each of `workspace_ids`.
        pub fn stored_workspaces(&self, workspace_ids: &[String]) -> StoredWorkspaces {
            let mut stored: StoredWorkspaces = workspace_ids
                .iter()
                .map(|ws| {
                    let docs = self
                        .doc_ids(ws)
                        .into_iter()
                        .map(|id| {
                            let frames = self
                                .doc_frames(ws, &id)
                                .iter()
                                .map(|f| f.to_vec())
                                .collect();
                            (id, frames)
                        })
                        .collect();
                    (ws.clone(), docs)
                })
                .collect();
            if let Some(raw) = super::web_local_storage_get(WORKSPACE_REGISTRY_KEY) {
                stored.insert(
                    crate::workbench::LOCAL_REGISTRY_WORKSPACE_ID.to_owned(),
                    std::collections::BTreeMap::from([(
                        "workspaces".to_owned(),
                        vec![raw.into_bytes()],
                    )]),
                );
            }
            stored
        }
    }

    impl LocalDocStore for WebDesktopStore {
        fn push_update(&self, workspace_id: &str, doc_id: &str, update: Vec<u8>) {
            if workspace_id == crate::workbench::LOCAL_REGISTRY_WORKSPACE_ID
                && doc_id == "workspaces"
            {
                if let Ok(json) = std::str::from_utf8(&update) {
                    super::web_local_storage_set(WORKSPACE_REGISTRY_KEY, json);
                }
                return;
            }
            WebDesktopStore::push_update(self, workspace_id, doc_id, update);
        }

        fn delete_doc(&self, workspace_id: &str, doc_id: &str) {
            WebDesktopStore::delete_doc(self, workspace_id, doc_id);
        }

        fn clear_workspace_blobs(&self, workspace_id: &str) {
            let _ = WebDesktopStore::delete_workspace(self, workspace_id);
        }

        fn load_blobs(
            &self,
            workspace_id: &str,
        ) -> std::collections::BTreeMap<String, Arc<Vec<u8>>> {
            self.blob_ids(workspace_id)
                .into_iter()
                .map(|id| {
                    let bytes = self.blob_bytes(workspace_id, &id).to_vec();
                    (id, Arc::new(bytes))
                })
                .collect()
        }

        fn put_blob(&self, workspace_id: &str, blob_id: &str, bytes: &[u8]) -> anyhow::Result<()> {
            WebDesktopStore::put_blob(self, workspace_id, blob_id, bytes.to_vec());
            Ok(())
        }

        fn retry_blob_writes(&self) {
            WebDesktopStore::retry_blob_writes(self);
        }

        fn set_route(&self, workspace_id: &str, doc_id: Option<&str>) {
            WebDesktopStore::set_route(self, workspace_id, doc_id.map(str::to_owned), None, None);
        }

        fn set_tabs(&self, workspace_id: &str, tabs: &str) {
            super::web_local_storage_set(&format!("affine.desktop.tabs.{workspace_id}"), tabs);
        }

        fn tabs(&self, workspace_id: &str) -> Option<String> {
            super::web_local_storage_get(&format!("affine.desktop.tabs.{workspace_id}"))
        }

        fn set_explorer_prefs(&self, workspace_id: &str, prefs: &str) {
            super::web_local_storage_set(
                &format!("affine.desktop.explorerPrefs.{workspace_id}"),
                prefs,
            );
        }

        fn explorer_prefs(&self, workspace_id: &str) -> Option<String> {
            super::web_local_storage_get(&format!("affine.desktop.explorerPrefs.{workspace_id}"))
        }

        fn set_view_route(&self, workspace_id: &str, route: &DesktopRoute) {
            let (doc_id, tag_id, collection_id) = match route {
                DesktopRoute::Doc(id) => (Some(id.clone()), None, None),
                DesktopRoute::Tag(id) => (None, Some(id.clone()), None),
                DesktopRoute::Collection(id) => (None, None, Some(id.clone())),
                _ => (None, None, None),
            };
            WebDesktopStore::set_route(self, workspace_id, doc_id, tag_id, collection_id);
        }
    }
}

#[cfg(target_arch = "wasm32")]
pub use web_store::{WebDesktopStore, flush_web_desktop};

#[cfg(target_arch = "wasm32")]
use wasm_bindgen::prelude::wasm_bindgen;

#[cfg(target_arch = "wasm32")]
#[wasm_bindgen]
extern "C" {
    pub type WebDesktopHost;

    #[wasm_bindgen(method, getter, js_name = themePreference)]
    fn theme_preference(this: &WebDesktopHost) -> String;

    #[wasm_bindgen(method, getter, js_name = defaultDocMode)]
    fn default_doc_mode(this: &WebDesktopHost) -> String;

    #[wasm_bindgen(method, getter, js_name = initialDocMode)]
    fn initial_doc_mode(this: &WebDesktopHost) -> Option<String>;

    #[wasm_bindgen(method, getter, js_name = initialTagId)]
    fn initial_tag_id(this: &WebDesktopHost) -> Option<String>;

    #[wasm_bindgen(method, getter, js_name = initialCollectionId)]
    fn initial_collection_id(this: &WebDesktopHost) -> Option<String>;

    #[wasm_bindgen(method, getter, js_name = initialBlockIds)]
    fn initial_block_ids(this: &WebDesktopHost) -> Option<js_sys::Array>;

    #[wasm_bindgen(method, getter, js_name = initialElementIds)]
    fn initial_element_ids(this: &WebDesktopHost) -> Option<js_sys::Array>;

    #[wasm_bindgen(method, js_name = savePreferences)]
    pub(crate) fn save_preferences(
        this: &WebDesktopHost,
        mode: Option<String>,
        theme: Option<String>,
    );

    #[wasm_bindgen(method, js_name = onSplitClosed)]
    pub(crate) fn on_split_closed(this: &WebDesktopHost);

    #[wasm_bindgen(method, js_name = watchSystemTheme)]
    fn watch_system_theme(this: &WebDesktopHost, callback: &js_sys::Function);
}

#[cfg(target_arch = "wasm32")]
const FULL_WIDTH_LAYOUT_KEY: &str = "affine.desktop.fullWidthLayout";

#[cfg(target_arch = "wasm32")]
#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(js_namespace = window, js_name = open)]
    pub(crate) fn open_document_tab(url: &str, target: &str, features: &str);

    #[wasm_bindgen(js_namespace = ["globalThis", "localStorage"], js_name = getItem, catch)]
    fn get_storage_item(key: &str) -> Result<Option<String>, wasm_bindgen::JsValue>;

    #[wasm_bindgen(js_namespace = ["globalThis", "localStorage"], js_name = setItem, catch)]
    fn set_storage_item(key: &str, value: &str) -> Result<(), wasm_bindgen::JsValue>;
}

#[cfg(target_arch = "wasm32")]
pub(crate) fn web_local_storage_get(key: &str) -> Option<String> {
    get_storage_item(key).ok().flatten()
}

#[cfg(target_arch = "wasm32")]
pub(crate) fn web_local_storage_set(key: &str, value: &str) {
    let _ = set_storage_item(key, value);
}

#[cfg(target_arch = "wasm32")]
pub(crate) fn save_full_width_layout(full_width: bool) {
    web_local_storage_set(FULL_WIDTH_LAYOUT_KEY, &full_width.to_string());
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn save_full_width_layout(_full_width: bool) {
    #[cfg(test)]
    tests::store_test_page_width(_full_width);
}

#[cfg(target_arch = "wasm32")]
fn system_theme(dark: bool) -> ThemeMode {
    if dark {
        ThemeMode::Dark
    } else {
        ThemeMode::Light
    }
}

/// IDs of the workspaces that Web Desktop keeps in its document store.
#[cfg(target_arch = "wasm32")]
#[wasm_bindgen::prelude::wasm_bindgen]
pub fn web_desktop_workspace_ids() -> Vec<String> {
    if let Some(raw) = web_local_storage_get("affine.desktop.workspaceRegistry")
        && let Ok(entries) = serde_json::from_str::<Vec<serde_json::Value>>(&raw)
    {
        let ids: Vec<String> = entries
            .into_iter()
            .filter_map(|v| v.get("id")?.as_str().map(str::to_owned))
            .filter(|id| !id.is_empty())
            .collect();
        if !ids.is_empty() {
            return ids;
        }
    }
    crate::showcase::SHOWCASE_WORKSPACE_IDS
        .map(str::to_owned)
        .to_vec()
}

/// Mount Web Desktop. If the store is unavailable, the shell keeps the showcase in memory.
#[cfg(target_arch = "wasm32")]
#[wasm_bindgen::prelude::wasm_bindgen]
pub fn wasm_desktop_main(
    dark: bool,
    split_view: bool,
    workspace_id: Option<String>,
    doc_id: Option<String>,
    store: Option<WebDesktopStore>,
    now_ms: f64,
    host: Option<WebDesktopHost>,
) -> Result<(), wasm_bindgen::JsError> {
    mount_web_desktop_with_configure(
        dark,
        split_view,
        workspace_id,
        doc_id,
        store,
        now_ms,
        host,
        false,
        |_, _| {},
    )
}

/// Mount the shell and let the host attach its ports before the first frame.
#[cfg(target_arch = "wasm32")]
pub fn mount_web_desktop_with_configure(
    dark: bool,
    split_view: bool,
    workspace_id: Option<String>,
    doc_id: Option<String>,
    store: Option<WebDesktopStore>,
    now_ms: f64,
    host: Option<WebDesktopHost>,
    public_only: bool,
    configure: impl FnOnce(&mut crate::DesktopShellView, &mut ui::Context<crate::DesktopShellView>)
    + 'static,
) -> Result<(), wasm_bindgen::JsError> {
    use crate::workbench::LocalDocStore;
    use ui::AppContext as _;
    use wasm_bindgen::{JsCast as _, closure::Closure};

    blocksuite_editor::theme::check_web_fonts()
        .map_err(|err| wasm_bindgen::JsError::new(&format!("{err:#}")))?;

    let date = js_sys::Date::new(&wasm_bindgen::JsValue::from_f64(now_ms));
    let read_ids = |read: fn(&WebDesktopHost) -> Option<js_sys::Array>| {
        host.as_ref()
            .and_then(read)
            .into_iter()
            .flat_map(|ids| ids.to_vec())
            .filter_map(|id| id.as_string().filter(|id| !id.is_empty()))
            .collect()
    };
    let (initial_sign_in_intent, oauth_error, deep_link_client) = (!public_only)
        .then(crate::cloud::web::sign_in_intent)
        .unwrap_or_default();
    let options = WebDesktopMountOptions {
        editor_font: WebDesktopMountOptions::editor_font_from_storage(web_local_storage_get),
        theme: system_theme(dark),
        theme_preference: match host
            .as_ref()
            .map(WebDesktopHost::theme_preference)
            .as_deref()
        {
            Some("light") => ThemePreference::Light,
            Some("dark") => ThemePreference::Dark,
            _ => ThemePreference::System,
        },
        default_doc_mode: if host
            .as_ref()
            .is_some_and(|host| host.default_doc_mode() == "edgeless")
        {
            DocMode::Edgeless
        } else {
            DocMode::Page
        },
        initial_workspace_id: workspace_id,
        initial_doc_id: doc_id,
        initial_tag_id: host.as_ref().and_then(WebDesktopHost::initial_tag_id),
        initial_collection_id: host
            .as_ref()
            .and_then(WebDesktopHost::initial_collection_id),
        initial_block_ids: read_ids(WebDesktopHost::initial_block_ids),
        initial_element_ids: read_ids(WebDesktopHost::initial_element_ids),
        initial_doc_mode: match host
            .as_ref()
            .and_then(WebDesktopHost::initial_doc_mode)
            .as_deref()
        {
            Some("page") => Some(DocMode::Page),
            Some("edgeless") => Some(DocMode::Edgeless),
            _ => None,
        },
        initial_sign_in_intent,
        oauth_error,
        deep_link_client,
        split_view,
        today_date: format!(
            "{:04}-{:02}-{:02}",
            date.get_full_year(),
            date.get_month() + 1,
            date.get_date(),
        ),
        saved_tabs: store
            .as_ref()
            .map(|store| {
                web_desktop_workspace_ids()
                    .into_iter()
                    .filter_map(|id| store.tabs(&id).map(|tabs| (id, tabs)))
                    .collect()
            })
            .unwrap_or_default(),
    };
    let now_ms = now_ms as i64;
    let stored = store
        .as_ref()
        .map(|store| store.stored_workspaces(&web_desktop_workspace_ids()));
    let (mut state, local) = match options.build_state(stored.as_ref(), now_ms) {
        Ok((state, sessions)) => {
            let local = store.map(|store| {
                // Read the startup bytes before JavaScript releases them. Graphics start later.
                let initial_blobs = sessions
                    .iter()
                    .map(|(id, _)| (id.clone(), store.load_blobs(id)))
                    .collect();
                (sessions, store, initial_blobs)
            });
            (state, local)
        }
        Err(err) => {
            if let Some(store) = &store {
                store.report_error(&format!("{err:#}"));
            }
            let (state, _) = options
                .build_state(None, now_ms)
                .map_err(|err| wasm_bindgen::JsError::new(&format!("{err:#}")))?;
            (state, None)
        }
    };
    state.set_full_width_layout(matches!(
        web_local_storage_get(FULL_WIDTH_LAYOUT_KEY).as_deref(),
        Some("true")
    ));
    let platform = std::rc::Rc::new(ui::WebPlatform::new(false));
    ui::Application::with_platform(platform).run(move |cx| {
        if let Err(err) = crate::register_desktop_fonts(cx) {
            wasm_bindgen::throw_str(&format!("failed to register desktop fonts on web: {err:#}"));
        }
        if let Err(err) = cx.open_window(ui::WindowOptions::default(), |window, cx| {
            cx.new(|cx| {
                let mut shell = options.mount_shell(state, cx);
                crate::dnd::wasm_external_drop::bind(window.to_async(cx), cx.weak_entity());
                if let Some(host) = &host {
                    let shell = cx.weak_entity();
                    let app = cx.to_async();
                    let callback = Closure::<dyn FnMut(bool)>::new(move |dark| {
                        app.update(|app| {
                            let _ = shell.update(app, |shell, cx| {
                                shell.set_system_theme(system_theme(dark), cx);
                            });
                        });
                    });
                    host.watch_system_theme(&callback.into_js_value().unchecked_into());
                }
                shell.use_web_chrome(host);
                configure(&mut shell, cx);
                if let Some((sessions, store, initial_blobs)) = local {
                    let workspaces = shell.bind_local_workspaces_with_blobs(
                        sessions,
                        std::rc::Rc::new(store),
                        initial_blobs,
                        now_ms,
                        cx,
                    );
                    let shell = cx.weak_entity();
                    let app = cx.to_async();
                    web_store::keep_bound(move || {
                        app.update(|app| {
                            if shell
                                .update(app, |shell, cx| shell.save_mounted_local_media(cx, true))
                                .is_err()
                            {
                                workspaces.save();
                            }
                        });
                    });
                }
                shell
            })
        }) {
            wasm_bindgen::throw_str(&format!("failed to open desktop web window: {err:#}"));
        }
    });
    Ok(())
}

#[cfg(test)]
pub(crate) use tests::TEST_PAGE_WIDTH;

#[cfg(test)]
mod tests {
    std::thread_local! {
        pub(crate) static TEST_PAGE_WIDTH: RefCell<Option<String>> = const { RefCell::new(None) };
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn store_test_page_width(full_width: bool) {
        TEST_PAGE_WIDTH.with_borrow_mut(|value| *value = Some(full_width.to_string()));
    }

    use std::{cell::RefCell, rc::Rc};

    use super::*;
    use crate::workbench::LocalDocStore;

    #[test]
    fn cold_desktop_resolves_groups_in_the_requested_workspace_after_valid_docs() {
        let workspace = crate::showcase::SHOWCASE_WORKSPACE_IDS[0];
        let initial = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
        let tag = initial.store.views().tags[0].definition.id.clone();
        let collection = initial.store.collections[0].id.clone();
        let doc = initial.split.active().active_route().clone();
        for (doc_id, tag_id, collection_id, expected) in [
            (
                None,
                Some(tag.clone()),
                None,
                DesktopRoute::Tag(tag.clone()),
            ),
            (
                Some("missing-doc".into()),
                Some("missing-tag".into()),
                Some(collection.clone()),
                DesktopRoute::Collection(collection),
            ),
            (
                doc.doc_id().map(str::to_owned),
                Some(tag),
                None,
                doc.clone(),
            ),
            (
                None,
                Some("missing-tag".into()),
                Some("missing-collection".into()),
                doc,
            ),
        ] {
            let (state, _) = WebDesktopMountOptions {
                initial_workspace_id: Some(workspace.into()),
                initial_doc_id: doc_id,
                initial_tag_id: tag_id,
                initial_collection_id: collection_id,
                ..Default::default()
            }
            .build_state(None, 0)
            .unwrap();
            assert_eq!(state.store.active_workspace().id, workspace);
            assert_eq!(state.split.active().active_route(), &expected);
        }
    }

    #[test]
    fn cold_desktop_ignores_doc_tag_and_collection_routes_of_a_missing_workspace() {
        let initial = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
        let tag = initial.store.views().tags[0].definition.id.clone();
        let collection = initial.store.collections[0].id.clone();
        let doc = initial
            .store
            .visible_docs()
            .last()
            .map(|doc| doc.id.clone());
        let fallback = initial.split.active().active_route().clone();
        assert_ne!(doc.as_deref(), fallback.doc_id());
        for (doc_id, tag_id, collection_id) in [
            (doc, None, None),
            (None, Some(tag), None),
            (None, None, Some(collection)),
        ] {
            let (state, _) = WebDesktopMountOptions {
                initial_workspace_id: Some("missing".into()),
                initial_doc_id: doc_id,
                initial_tag_id: tag_id,
                initial_collection_id: collection_id,
                ..Default::default()
            }
            .build_state(None, 0)
            .unwrap();
            assert_eq!(state.split.active().active_route(), &fallback);
        }
    }

    #[derive(Default)]
    struct MountStore {
        routes: RefCell<Vec<DesktopRoute>>,
        tabs: RefCell<BTreeMap<String, String>>,
    }

    impl LocalDocStore for MountStore {
        fn push_update(&self, _: &str, _: &str, _: Vec<u8>) {}
        fn delete_doc(&self, _: &str, _: &str) {}
        fn set_route(&self, _: &str, _: Option<&str>) {}
        fn set_view_route(&self, _: &str, route: &DesktopRoute) {
            self.routes.borrow_mut().push(route.clone());
        }
        fn set_tabs(&self, workspace: &str, tabs: &str) {
            self.tabs.borrow_mut().insert(workspace.into(), tabs.into());
        }
        fn tabs(&self, workspace: &str) -> Option<String> {
            self.tabs.borrow().get(workspace).cloned()
        }
    }

    #[test]
    fn cold_mount_opens_kept_tabs_then_the_url_route_and_split_modes_before_the_first_route_write()
    {
        let workspace = crate::showcase::SHOWCASE_WORKSPACE_IDS[0];
        let kept: BTreeMap<_, _> = [(
            workspace.to_owned(),
            r#"{"tabs":[{"views":[{"kind":"doc","id":"doc-arch"}]}]}"#.to_owned(),
        )]
        .into();
        // (document, mode, kept tabs, modes of the two panes)
        for ((doc, mode, saved_tabs), expected) in [
            (
                ("doc-sync", Some(DocMode::Edgeless), kept.clone()),
                [DocViewMode::Edgeless, DocViewMode::Page],
            ),
            (
                ("doc-arch", None, BTreeMap::new()),
                [DocViewMode::Page, DocViewMode::Edgeless],
            ),
            (
                ("doc-arch", None, kept.clone()),
                [DocViewMode::Page, DocViewMode::Edgeless],
            ),
        ] {
            let options = WebDesktopMountOptions {
                initial_workspace_id: Some(workspace.into()),
                initial_doc_id: Some(doc.into()),
                initial_doc_mode: mode,
                initial_block_ids: mode.map(|_| "blk-1".to_owned()).into_iter().collect(),
                split_view: true,
                saved_tabs,
                ..Default::default()
            };
            let (state, sessions) = options
                .build_state(Some(&StoredWorkspaces::default()), 100)
                .unwrap();
            let store = Rc::new(MountStore::default());
            store.set_tabs(workspace, r#"{"tabs":[{"views":[{"kind":"all"}]}]}"#);
            let app = ui::Application::with_platform(ui::HeadlessPlatform::new(1440, 900, 1.0))
                .run_embedded(|_| {});
            let shell = app.update(|cx| {
                use ui::AppContext as _;
                cx.new(|cx| {
                    let mut shell = options.mount_shell(state, cx);
                    shell.bind_local_workspaces(sessions, store.clone(), 100, cx);
                    shell
                })
            });
            let route = DesktopRoute::Doc(doc.into());
            assert_eq!(store.routes.borrow().first(), Some(&route), "{doc}");
            app.update(|cx| {
                let split = &shell.read(cx).state.split;
                let panes: Vec<_> = split
                    .panes
                    .iter()
                    .map(|pane| (pane.active_route().clone(), pane.active_mode()))
                    .collect();
                assert_eq!(
                    panes,
                    [(route.clone(), expected[0]), (route.clone(), expected[1])],
                    "{doc}"
                );
            });
        }
    }

    #[test]
    fn split_url_keeps_two_views_and_the_saved_pane_across_two_reloads() {
        use ui::AppContext as _;

        let workspace = crate::showcase::SHOWCASE_WORKSPACE_ID;
        let store = Rc::new(MountStore::default());
        let app = ui::Application::with_platform(ui::HeadlessPlatform::new(1280, 800, 1.0))
            .run_embedded(|_| {});
        let mut options = WebDesktopMountOptions {
            initial_workspace_id: Some(workspace.into()),
            initial_doc_id: Some("doc-arch".into()),
            split_view: true,
            ..Default::default()
        };
        let mut first_save = None;
        for _ in 0..3 {
            options.saved_tabs = store.tabs.borrow().clone();
            let (state, sessions) = options.build_state(None, 0).unwrap();
            let shell = app.update(|cx| {
                cx.new(|cx| {
                    let mut shell = options.mount_shell(state, cx);
                    shell.bind_local_workspaces(sessions, store.clone(), 0, cx);
                    shell
                })
            });
            app.update(|cx| {
                let split = &shell.read(cx).state.split;
                assert_eq!(split.panes.len(), 2);
                assert_eq!(split.active_pane, 1);
                for (pane, mode) in split
                    .panes
                    .iter()
                    .zip([DocViewMode::Page, DocViewMode::Edgeless])
                {
                    assert_eq!(pane.active_route().doc_id(), Some("doc-arch"));
                    assert_eq!(pane.active_mode(), mode);
                }
            });
            let saved = store.tabs(workspace).expect("saved tabs");
            let first = first_save.get_or_insert_with(|| saved.clone());
            assert_eq!(saved.as_str(), first.as_str());
        }

        options.saved_tabs = store.tabs.borrow().clone();
        options.split_view = false;
        let (state, _) = options.build_state(None, 0).unwrap();
        assert_eq!(state.split.active_pane, 1);
        assert_eq!(state.split.active().active_mode(), DocViewMode::Edgeless);
    }

    #[test]
    fn split_url_with_an_explicit_mode_keeps_its_active_view_and_saved_tabs_on_reload() {
        use ui::AppContext as _;

        let workspace = crate::showcase::SHOWCASE_WORKSPACE_ID;
        let app = ui::Application::with_platform(ui::HeadlessPlatform::new(1280, 800, 1.0))
            .run_embedded(|_| {});
        for (mode, expected) in [
            (DocMode::Page, DocViewMode::Page),
            (DocMode::Edgeless, DocViewMode::Edgeless),
        ] {
            let store = Rc::new(MountStore::default());
            let mut options = WebDesktopMountOptions {
                initial_workspace_id: Some(workspace.into()),
                initial_doc_id: Some("doc-arch".into()),
                initial_doc_mode: Some(mode),
                split_view: true,
                ..Default::default()
            };
            let mut first_save = None;
            for _ in 0..2 {
                options.saved_tabs = store.tabs.borrow().clone();
                let (state, sessions) = options.build_state(None, 0).unwrap();
                let split = &state.split;
                assert_eq!(split.panes.len(), 2);
                assert_eq!(split.active_pane, 0);
                assert_eq!(split.active().active_mode(), expected);
                app.update(|cx| {
                    cx.new(|cx| {
                        let mut shell = options.mount_shell(state, cx);
                        shell.bind_local_workspaces(sessions, store.clone(), 0, cx);
                        shell
                    })
                });
                let saved = store.tabs(workspace).expect("saved tabs");
                let first = first_save.get_or_insert_with(|| saved.clone());
                assert_eq!(saved.as_str(), first.as_str());
            }
        }
    }

    #[test]
    fn split_block_url_replaces_another_docs_views_and_persists_the_selected_mode() {
        use ui::AppContext as _;

        let workspace = crate::showcase::SHOWCASE_WORKSPACE_ID;
        let app = ui::Application::with_platform(ui::HeadlessPlatform::new(1280, 800, 1.0))
            .run_embedded(|_| {});
        for views in [
            r#"{"kind":"doc","id":"doc-arch"},{"kind":"doc","id":"doc-arch","edgeless":true}"#,
            r#"{"kind":"doc","id":"doc-arch"},{"kind":"doc","id":"doc-arch"},{"kind":"doc","id":"doc-arch","edgeless":true}"#,
        ] {
            let store = Rc::new(MountStore::default());
            store.set_tabs(workspace, &format!(
                r#"{{"tabs":[{{"views":[{views}]}},{{"views":[{{"kind":"all"}}]}}],"active_pane":1}}"#
            ));
            let mut options = WebDesktopMountOptions {
                initial_workspace_id: Some(workspace.into()),
                initial_doc_id: Some("doc-sync".into()),
                initial_doc_mode: Some(DocMode::Edgeless),
                initial_block_ids: vec!["blk-1".into()],
                split_view: true,
                ..Default::default()
            };
            for mode in [Some(DocMode::Edgeless), None, Some(DocMode::Page)] {
                options.saved_tabs = store.tabs.borrow().clone();
                options.initial_doc_mode = mode;
                let (state, sessions) = options.build_state(None, 0).unwrap();
                let shell = app.update(|cx| {
                    cx.new(|cx| {
                        let mut shell = options.mount_shell(state, cx);
                        shell.bind_local_workspaces(sessions, store.clone(), 0, cx);
                        shell
                    })
                });
                let active = usize::from(mode != Some(DocMode::Edgeless));
                app.update(|cx| {
                    let split = &shell.read(cx).state.split;
                    assert_eq!(split.panes.len(), 2);
                    assert_eq!(split.panes[0].tabs.len(), 2);
                    assert_eq!(split.active_pane, active);
                    for (pane, mode) in split
                        .panes
                        .iter()
                        .zip([DocViewMode::Edgeless, DocViewMode::Page])
                    {
                        assert_eq!(pane.active_route().doc_id(), Some("doc-sync"));
                        assert_eq!(pane.active_mode(), mode);
                    }
                });
                let saved: serde_json::Value =
                    serde_json::from_str(&store.tabs(workspace).unwrap()).unwrap();
                assert_eq!(
                    saved,
                    serde_json::json!({
                        "tabs": [
                            {"pinned": false, "views": [
                                {"kind": "doc", "id": "doc-sync", "edgeless": true},
                                {"kind": "doc", "id": "doc-sync", "edgeless": false}
                            ]},
                            {"pinned": false, "views": [{"kind": "all", "edgeless": false}]}
                        ],
                        "active_tab": 0,
                        "active_pane": active
                    })
                );
            }
        }
    }

    #[test]
    fn cold_block_link_selects_the_ordered_page_targets_in_the_requested_workspace() {
        use blocksuite_editor::directory::EditorDocMode;
        use blocksuite_playground_doc::schema::{BlockSpec, ParagraphType};
        use std::rc::Rc;

        let (_, sessions) = DesktopAppState::open_local(
            &StoredWorkspaces::default(),
            ThemeMode::Light,
            "2026-12-02",
            100,
        )
        .unwrap();
        let mut stored = StoredWorkspaces::default();
        let mut target_doc = None;
        let workspace_id = crate::showcase::SHOWCASE_WORKSPACE_IDS[1];
        for (workspace, mut session) in sessions {
            if workspace == workspace_id {
                let (summary, pending) = session
                    .create_document("Cold link target", EditorDocMode::Edgeless, None, 101)
                    .unwrap();
                session.enqueue_pending_persist_updates(pending);
                let doc = summary.id.as_str().to_owned();
                session.open_document(&doc).unwrap();
                let page = session.active_doc_mut().unwrap();
                for (id, text) in [("second", "Second block"), ("first", "First block")] {
                    page.add_block(
                        id,
                        BlockSpec::Paragraph {
                            paragraph_type: ParagraphType::Text,
                            text: text.into(),
                        },
                        Some("note-1"),
                        None,
                        102,
                    )
                    .unwrap();
                }
                target_doc = Some((doc, page.encode_update_v1().unwrap()));
            }
            for frame in session.drain_persist_updates() {
                stored
                    .entry(workspace.clone())
                    .or_default()
                    .entry(frame.doc_id)
                    .or_default()
                    .push(frame.update);
            }
        }
        let (doc, update) = target_doc.unwrap();
        stored
            .entry(workspace_id.into())
            .or_default()
            .insert(doc.clone(), vec![update]);

        for split_view in [false, true] {
            let options = WebDesktopMountOptions {
                initial_workspace_id: Some(workspace_id.into()),
                initial_doc_id: Some(doc.clone()),
                initial_block_ids: ["missing", "first", "second", "first"]
                    .map(str::to_owned)
                    .to_vec(),
                split_view,
                ..Default::default()
            };
            let (state, _) = options.build_state(Some(&stored), 103).unwrap();
            let state = std::cell::RefCell::new(Some(state));
            let platform = ui::HeadlessPlatform::new(1440, 900, 1.0);

            let handle = Rc::new(std::cell::Cell::new(None));
            let mounted = handle.clone();
            let app = ui::Application::with_platform(platform.clone()).run_embedded(move |cx| {
                use ui::AppContext;
                crate::register_desktop_fonts(cx).unwrap();
                mounted.set(Some(
                    cx.open_window(ui::WindowOptions::default(), |_, cx| {
                        cx.new(|cx| options.mount_shell(state.borrow_mut().take().unwrap(), cx))
                    })
                    .unwrap(),
                ));
            });
            platform.windows()[0].request_frame();
            platform.run_until_parked();
            app.update(|cx| {
                handle
                    .get()
                    .unwrap()
                    .update(cx, |shell, _, cx| {
                        assert_eq!(shell.state.store.active_workspace().id, workspace_id);
                        let pane = shell.state.split.active();
                        assert_eq!(pane.active_route().doc_id(), Some(doc.as_str()));
                        assert_eq!(pane.active_mode(), DocViewMode::Page);
                        let editor = shell.editor_host().pane_entity(pane.id).unwrap();
                        assert_eq!(editor.read(cx).block_selection(), ["first", "second"]);
                    })
                    .unwrap();
            });
        }
    }

    #[test]
    fn copied_edgeless_link_cold_opens_with_its_element_selected_and_centered() {
        use playground::{BlockLink, ParsedBlockLink, edgeless::EdgelessElementAction};
        use ui::AppContext;

        let mut source = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
        source.open_doc_in_active_pane("doc-board");
        source.split.active_mut().set_mode(DocViewMode::Edgeless);
        let (platform, app, source_handle, source_window) =
            crate::editor_host::tests::open_test_shell(source, 1280, 800);
        source_window.request_frame();
        platform.run_until_parked();
        let copied = app.update(|cx| {
            source_handle
                .update(cx, |shell, _, cx| {
                    let editor = shell
                        .editor_host()
                        .pane_entity(shell.state.split.active().id)
                        .unwrap();
                    editor.update(cx, |view, cx| {
                        view.set_web_desktop_link_mode(true);
                        view.edgeless_set_selection(["shape-sidebar".to_owned()], cx);
                        view.apply_edgeless_element_action(
                            EdgelessElementAction::CopyElementLink,
                            cx,
                        );
                    });
                })
                .unwrap();
            cx.read_from_clipboard().unwrap().text().unwrap()
        });
        assert!(copied.contains("/desktop/?workspace="), "{copied}");
        assert!(
            copied.ends_with("&mode=edgeless&elementIds=shape-sidebar"),
            "{copied}"
        );
        let Some(ParsedBlockLink::Edgeless {
            workspace_id,
            doc_id,
            block_ids,
            element_ids,
            ..
        }) = BlockLink::parse(&copied)
        else {
            panic!("expected an Edgeless selection link");
        };
        let options = WebDesktopMountOptions {
            initial_workspace_id: Some(workspace_id),
            initial_doc_id: Some(doc_id),
            initial_doc_mode: Some(DocMode::Edgeless),
            initial_block_ids: block_ids,
            initial_element_ids: element_ids,
            ..Default::default()
        };
        let (cold, _) = options.build_state(None, 100).unwrap();
        let handle = app.update(|cx| {
            cx.open_window(ui::WindowOptions::default(), |_, cx| {
                cx.new(|cx| options.mount_shell(cold, cx))
            })
            .unwrap()
        });
        let cold_window = platform.windows().pop().unwrap();
        for _ in 0..2 {
            cold_window.request_frame();
            platform.run_until_parked();
            app.update(|cx| {
                handle
                    .update(cx, |shell, window, cx| {
                        let pane = shell.state.split.active();
                        assert_eq!(pane.active_route().doc_id(), Some("doc-board"));
                        assert_eq!(pane.active_mode(), DocViewMode::Edgeless);
                        assert!(
                            window
                                .frame_snapshot()
                                .elements
                                .contains_key("edgeless.selection_box")
                        );
                        let editor = shell.editor_host().pane_entity(pane.id).unwrap();
                        editor.update(cx, |view, cx| {
                            let center = view
                                .edgeless_camera()
                                .viewport_center_world(view.canvas_rect(window).1);
                            assert!(
                                (center.0 - 730.).abs() < 1. && (center.1 - 142.).abs() < 1.,
                                "{center:?}"
                            );
                            view.set_web_desktop_link_mode(true);
                            cx.write_to_clipboard(ui::ClipboardItem::new_string(String::new()));
                            view.apply_edgeless_element_action(
                                EdgelessElementAction::CopyElementLink,
                                cx,
                            );
                            assert_eq!(
                                cx.read_from_clipboard().unwrap().text().as_deref(),
                                Some(copied.as_str())
                            );
                        });
                    })
                    .unwrap();
            });
        }
    }

    #[test]
    fn explicit_cold_doc_mode_changes_only_the_primary_pane_view() {
        use affine_store::workspace_db::{DocPropertiesRow, WorkspaceDbTableName};

        let table = WorkspaceDbTableName::DocProperties;
        let (_, sessions) = DesktopAppState::open_local(
            &StoredWorkspaces::default(),
            ThemeMode::Light,
            "2026-11-28",
            100,
        )
        .unwrap();
        let mut stored = StoredWorkspaces::default();
        for (workspace, mut session) in sessions {
            if workspace == crate::showcase::SHOWCASE_WORKSPACE_ID {
                session
                    .set_doc_primary_mode("doc-arch", "page", 101)
                    .unwrap();
            }
            let docs = stored.entry(workspace).or_default();
            for frame in session.drain_persist_updates() {
                docs.entry(frame.doc_id).or_default().push(frame.update);
            }
        }
        for (doc_id, primary, initial, expected) in [
            (
                "doc-arch",
                DocMode::Page,
                Some(DocMode::Edgeless),
                DocViewMode::Edgeless,
            ),
            (
                "doc-board",
                DocMode::Edgeless,
                Some(DocMode::Page),
                DocViewMode::Page,
            ),
            ("doc-arch", DocMode::Page, None, DocViewMode::Page),
            ("doc-board", DocMode::Edgeless, None, DocViewMode::Edgeless),
        ] {
            for split_view in [false, true] {
                let options = WebDesktopMountOptions {
                    default_doc_mode: DocMode::Edgeless,
                    initial_doc_id: Some(doc_id.into()),
                    initial_doc_mode: initial,
                    split_view,
                    ..Default::default()
                };
                let (state, sessions) = options.build_state(Some(&stored), 102).unwrap();
                let pane = &state.split.panes[0];
                assert_eq!(pane.active_route().doc_id(), Some(doc_id));
                assert_eq!(pane.active_mode(), expected);
                assert_eq!(
                    state.store.get_doc(doc_id).unwrap().meta.default_mode,
                    primary
                );
                let session = sessions
                    .iter()
                    .find(|(id, _)| *id == state.store.active_workspace().id)
                    .map(|(_, session)| session)
                    .unwrap();
                let dir = session.directory().lock_directory();
                let properties = dir
                    .db()
                    .db_table(table)
                    .unwrap()
                    .get_row::<DocPropertiesRow>(doc_id)
                    .unwrap()
                    .unwrap();
                assert_eq!(properties.primary_mode.as_deref(), Some(primary.as_str()));
            }
        }
    }

    #[test]
    fn cold_desktop_mount_restores_editor_font_and_validates_storage() {
        use playground::EditorFontStyle::{Mono, Sans, Serif};

        for (style, size, expected_style, expected_size) in [
            (Some("serif"), Some("20"), Serif, 20),
            (Some("mono"), Some("12"), Mono, 12),
            (Some("sans"), Some("24"), Sans, 24),
            (Some("unknown"), Some("25"), Sans, 16),
            (Some("unknown"), Some("11"), Sans, 16),
            (Some("unknown"), Some("NaN"), Sans, 16),
            (None, None, Sans, 16),
        ] {
            let editor_font = WebDesktopMountOptions::editor_font_from_storage(|key| {
                match key {
                    super::EDITOR_FONT_STYLE_KEY => style,
                    super::EDITOR_FONT_SIZE_KEY => size,
                    _ => panic!("Unexpected key {key}"),
                }
                .map(str::to_owned)
            });
            let (state, _) = WebDesktopMountOptions {
                editor_font,
                ..Default::default()
            }
            .build_state(None, 0)
            .unwrap();
            assert_eq!(state.editor_font.style, expected_style);
            assert_eq!(state.editor_font.size(), expected_size);
        }
    }

    #[test]
    fn cold_desktop_mount_restores_preferences_and_uses_the_latest_system_theme() {
        let default = WebDesktopMountOptions::default();
        let (mut first, _) = default.build_state(None, 0).unwrap();
        assert_eq!(first.default_doc_mode, DocMode::Page);
        first.default_doc_mode = DocMode::Edgeless;
        first.set_theme_preference(ThemePreference::Light);
        let saved = WebDesktopMountOptions {
            default_doc_mode: first.default_doc_mode,
            theme_preference: first.theme_preference,
            theme: ThemeMode::Dark,
            ..default
        };
        let (mut second, _) = saved.build_state(None, 0).unwrap();
        assert_eq!(second.default_doc_mode, DocMode::Edgeless);
        assert_eq!(second.theme, ThemeMode::Light);
        for system in [ThemeMode::Light, ThemeMode::Dark] {
            second.set_system_theme(system);
            assert_eq!(second.theme, ThemeMode::Light);
        }
        second.set_theme_preference(ThemePreference::System);
        assert_eq!(second.theme, ThemeMode::Dark);
        second.set_system_theme(ThemeMode::Light);
        assert_eq!(second.theme, ThemeMode::Light);
    }
}
