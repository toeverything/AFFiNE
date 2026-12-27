//! What an app root adds to the mobile shell: `DocActions` rows, Home/Page header actions,
//! `KeyboardToolbar` actions, contributed bottom sheets, and narrow handles for shell state,
//! preferences, navigation, document directory, page editing, and cloud transport ports.
//!
//! The four tabs of the bottom tab bar stay unchanged. A public build registers no
//! contributions, leaving rendering and per-frame allocations unchanged.

mod doc_directory;
mod editor_actions;
mod editor_handle;
mod font_scale;
mod navigation;
mod preferences_store;
#[cfg(test)]
mod preferences_tests;
mod semantics;
mod server_features;
pub use server_features::ShellServerFeatures;
mod sheet_slot;
#[cfg(test)]
mod tests;

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

#[cfg(not(target_arch = "wasm32"))]
use std::path::PathBuf;

use affine_client::{
    AccountAccess,
    remote::{ByteStreamPort, OpaqueEventHub},
};
use affine_store::AccountScope;
use ui::{App, AppContext as _, Context, Entity, WeakEntity};
use ui_tokens::{IconDef, ThemeMode};

pub use affine_client::PickedMediaInput;
use doc_directory::LiveDirectory;
pub use doc_directory::{
    CollectionDirectoryEntry, DocDirectoryEntry, DocSyncStatus, ShellDocDirectory,
    TagDirectoryEntry,
};
use editor_actions::BoundEditorActions;
pub use editor_actions::MobileEditorAction;
pub(crate) use editor_actions::{
    EDGELESS_SELECTION_A11Y_PREFIX, EDGELESS_SELECTION_CONTRIB_BORDER_PX,
    EDGELESS_SELECTION_CONTRIB_BOTTOM_PX, EDGELESS_SELECTION_CONTRIB_BTN_HEIGHT_PX,
    edgeless_selection_a11y_id,
};
pub use editor_handle::{EditorError, MobileEditorHandle, MobileEditors};
pub(crate) use editor_handle::{LiveEditorState, LiveMobileEditor};
pub use font_scale::{
    DEFAULT_FONT_SCALE, MAX_FONT_SCALE, MIN_FONT_SCALE, ShellFontScale, normalize_font_scale,
};
pub use navigation::ShellNavigation;
pub use playground::{
    EditRejected, EditorSelection, HostAction, HostActionEvent, HostActionSurface, PageEdit,
};
pub use preferences_store::ShellPreferencesStore;
pub use semantics::{SemanticNode, SheetSemantics};
pub(crate) use semantics::{SemanticsCollector, SemanticsSlot};
use sheet_slot::ActiveContributedSheet;
pub use sheet_slot::{
    ContributedPresentation, ContributedSheet, MediaPickKind, PickStartError, SheetHandle,
};

use crate::{
    Locale, MobileAppState, MobileShellView,
    state::{DocAction, MobileSheet, workspace_account_scope},
};

/// The start of every contributed ID, so that it never names a built-in element.
pub const CONTRIBUTED_ID_PREFIX: &str = "contrib.";

/// Maker of a [`ByteStreamPort`] attached by the native mobile host.
pub type StreamPorts = Rc<dyn Fn() -> Box<dyn ByteStreamPort>>;

/// The document or workspace scope that a contributed action or sheet works on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DocScope {
    /// The signed-in account of a cloud workspace, or `None` for a local workspace.
    pub account: Option<AccountScope>,
    /// The server ID of a cloud workspace, or the ID of a local workspace.
    pub workspace_id: String,
    pub doc_id: String,
}

/// A row of the `DocActions` sheet of a page. It runs after the sheet closes.
#[derive(Clone)]
pub struct ContextAction {
    /// Starts with [`CONTRIBUTED_ID_PREFIX`]. It is also the ID of the row in the accessibility
    /// tree.
    pub id: &'static str,
    pub label: &'static str,
    /// Optional localized label. `None` uses `label` in every language.
    pub label_in: Option<fn(Locale) -> &'static str>,
    pub icon: IconDef,
    /// Whether the row shows for the active document scope. `None` shows it for every document.
    pub visible: Option<Rc<dyn Fn(&DocScope, &App) -> bool>>,
    pub run: Rc<dyn Fn(&DocScope, &mut App)>,
}

impl ContextAction {
    pub fn with_label_in(mut self, label_in: fn(Locale) -> &'static str) -> Self {
        self.label_in = Some(label_in);
        self
    }

    pub fn label(&self, locale: Locale) -> &'static str {
        self.label_in.map_or(self.label, |f| f(locale))
    }

    pub(crate) fn shows(&self, scope: &DocScope, cx: &App) -> bool {
        self.visible
            .as_ref()
            .is_none_or(|visible| visible(scope, cx))
    }
}

/// Which mobile header trailing bar hosts a [`HeaderAction`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HeaderActionSurface {
    /// Trailing action bar of the Home header.
    Home,
    /// Trailing action bar of a non-trashed document Page header.
    Page,
}

/// A trailing icon button contributed to the Home header or the document Page header.
#[derive(Clone)]
pub struct HeaderAction {
    /// Starts with [`CONTRIBUTED_ID_PREFIX`] and is unique among header actions on its surface.
    pub id: &'static str,
    pub label: &'static str,
    /// Optional localized label. `None` uses `label` in every language.
    pub label_in: Option<fn(Locale) -> &'static str>,
    pub icon: IconDef,
    pub surface: HeaderActionSurface,
    /// Whether the button shows for the active scope. `None` shows it for every scope.
    pub visible: Option<Rc<dyn Fn(&DocScope, &App) -> bool>>,
    /// Runs when the user taps the button.
    pub run: Rc<dyn Fn(&DocScope, &mut App)>,
}

impl HeaderAction {
    pub fn label(&self, locale: Locale) -> &'static str {
        self.label_in.map_or(self.label, |f| f(locale))
    }

    pub(crate) fn shows(&self, scope: &DocScope, cx: &App) -> bool {
        self.visible
            .as_ref()
            .is_none_or(|visible| visible(scope, cx))
    }
}

/// An icon button contributed above the editing `KeyboardToolbar` (`>= 44 pt` touch target).
#[derive(Clone)]
pub struct KeyboardToolbarAction {
    /// Starts with [`CONTRIBUTED_ID_PREFIX`] and is unique among keyboard toolbar actions.
    pub id: &'static str,
    pub label: &'static str,
    /// Optional localized label. `None` uses `label` in every language.
    pub label_in: Option<fn(Locale) -> &'static str>,
    pub icon: IconDef,
    /// Whether the button shows for the active page scope. `None` shows it for every writable page.
    pub visible: Option<Rc<dyn Fn(&DocScope, &App) -> bool>>,
    /// Runs when the user taps the button.
    pub run: Rc<dyn Fn(&DocScope, &mut App)>,
}

impl KeyboardToolbarAction {
    pub fn label(&self, locale: Locale) -> &'static str {
        self.label_in.map_or(self.label, |f| f(locale))
    }

    pub(crate) fn shows(&self, scope: &DocScope, cx: &App) -> bool {
        self.visible
            .as_ref()
            .is_none_or(|visible| visible(scope, cx))
    }
}

/// The resolved theme of the shell. A contributed view that reads it while it renders renders
/// again when the theme changes, without rebuilding the view.
#[derive(Clone)]
pub struct ShellTheme(Entity<ThemeMode>);

impl ShellTheme {
    pub fn get(&self, cx: &App) -> ThemeMode {
        *self.0.read(cx)
    }
}

/// The display language of the shell. A contributed view that reads it while it renders renders
/// again when the language changes, without rebuilding the view.
#[derive(Clone)]
pub struct ShellLocale(Entity<Locale>);

impl ShellLocale {
    pub fn get(&self, cx: &App) -> Locale {
        *self.0.read(cx)
    }
}

/// The registration surface that [`ShellConfigure`] gets for the shell. It has no access to the
/// shell view.
pub struct WindowContributions<'a> {
    shell: &'a mut MobileShellView,
}

impl<'a> WindowContributions<'a> {
    #[cfg(test)]
    pub(crate) fn for_test(shell: &'a mut MobileShellView) -> Self {
        Self { shell }
    }

    /// Add a row to the `DocActions` sheet. An action with the same ID replaces it. An action
    /// whose ID does not start with [`CONTRIBUTED_ID_PREFIX`] is not added.
    pub fn add_context_action(&mut self, action: ContextAction) {
        if !action.id.starts_with(CONTRIBUTED_ID_PREFIX) {
            return;
        }
        let always_visible = action.visible.is_none();
        let row = DocAction::Contributed {
            id: action.id,
            label: action.label(self.shell.state.locale()),
            icon: action.icon,
        };
        let shell = &mut *self.shell;
        shell
            .contributions
            .context_actions
            .retain(|known| known.id != action.id);
        shell.contributions.context_actions.push(action);
        let rows = &mut shell.state.context_actions;
        rows.retain(|known| known.a11y_id() != row.a11y_id());
        if always_visible {
            rows.push(row);
        }
    }

    /// Add a trailing action button to the Home or document Page header. An action with the
    /// same ID replaces it. An action whose ID does not start with [`CONTRIBUTED_ID_PREFIX`] is
    /// ignored.
    pub fn add_header_action(&mut self, action: HeaderAction) {
        if !action.id.starts_with(CONTRIBUTED_ID_PREFIX) {
            return;
        }
        let actions = &mut self.shell.contributions.header_actions;
        actions.retain(|known| known.id != action.id);
        actions.push(action);
    }

    /// Add an action button to the editing `KeyboardToolbar` slot (`>= 44 pt` touch target). An
    /// action with the same ID replaces it. An action whose ID does not start with
    /// [`CONTRIBUTED_ID_PREFIX`] is ignored.
    pub fn add_keyboard_toolbar_action(&mut self, action: KeyboardToolbarAction) {
        if !action.id.starts_with(CONTRIBUTED_ID_PREFIX) {
            return;
        }
        let actions = &mut self.shell.contributions.keyboard_toolbar_actions;
        actions.retain(|known| known.id != action.id);
        actions.push(action);
    }

    /// Add an action to one or more embedded mobile editor surfaces (`SlashMenu`,
    /// `EmptyParagraph`, `CodeBlockToolbar`, `ImageBlockToolbar`, `EdgelessSelection`, and
    /// `KeyboardToolbar`). The action replaces any existing editor action with the same ID.
    /// Its ID must start with [`CONTRIBUTED_ID_PREFIX`].
    pub fn add_editor_action(&mut self, action: MobileEditorAction) {
        if !action.action.id.starts_with(CONTRIBUTED_ID_PREFIX) {
            return;
        }
        let contributions = &mut self.shell.contributions;
        contributions
            .editor_actions
            .retain(|known| known.action.id != action.action.id);
        contributions.editor_actions.push(action);
        contributions.editor_actions_revision =
            contributions.editor_actions_revision.wrapping_add(1);
    }

    /// Register a contributed bottom sheet. A sheet with the same ID replaces it. A sheet whose
    /// ID does not start with [`CONTRIBUTED_ID_PREFIX`] is ignored.
    pub fn register_bottom_sheet(&mut self, sheet: ContributedSheet) {
        if !sheet.id.starts_with(CONTRIBUTED_ID_PREFIX) {
            return;
        }
        let sheets = &mut self.shell.contributions.sheets;
        sheets.retain(|known| known.id != sheet.id);
        sheets.push(sheet);
    }

    /// Handle for opening, closing, and coordinating contributed bottom sheets with the back stack.
    pub fn sheets(&self) -> SheetHandle {
        let contributions = &self.shell.contributions;
        SheetHandle::new(contributions.shell.clone(), contributions.live.clone())
    }

    /// The maker of streamed-response ports of the signed-in accounts, or `None` when the host
    /// attached none.
    pub fn stream_ports(&self) -> Option<StreamPorts> {
        self.shell.contributions.stream_ports.clone()
    }

    /// The custom event hub of the workspace connections of the signed-in accounts, or `None`
    /// when the host attached none.
    pub fn opaque_events(&self) -> Option<OpaqueEventHub> {
        self.shell.contributions.opaque_events.clone()
    }

    /// The reactive resolved theme of this shell, for contributed views.
    pub fn theme(&self) -> ShellTheme {
        self.shell.contributions.theme.clone()
    }

    /// The reactive display language of this shell, for contributed views.
    pub fn locale(&self) -> ShellLocale {
        self.shell.contributions.locale.clone()
    }

    /// Read-only document directory handle for the active workspace.
    pub fn doc_directory(&self) -> ShellDocDirectory {
        let contributions = &self.shell.contributions;
        if !contributions.directory_used.replace(true) {
            self.shell.sync_live_directory();
        }
        ShellDocDirectory::new(
            contributions.shell.clone(),
            contributions.live.clone(),
            contributions.live_directory.clone(),
        )
    }

    /// Restricted navigation handle targeting the mobile shell.
    pub fn navigation(&self) -> ShellNavigation {
        let contributions = &self.shell.contributions;
        ShellNavigation::new(contributions.shell.clone(), contributions.live.clone())
    }

    /// Restricted page editor handle for the embedded mobile editor.
    pub fn editors(&self) -> MobileEditors {
        let contributions = &self.shell.contributions;
        contributions.editors_used.set(true);
        MobileEditors::new(contributions.shell.clone(), contributions.live.clone())
    }

    /// Host-neutral namespaced key-value preference store backed by the host's preference file
    /// once mounted, or isolated process memory in tests and Wasm builds.
    pub fn preferences_kv(&self) -> ShellPreferencesStore {
        self.shell.contributions.preferences.clone()
    }
}

/// Extra composition that an app root runs on the mobile shell after the host attaches its
/// platform services.
pub type ShellConfigure = fn(&mut WindowContributions<'_>);

pub(crate) struct Contributions {
    pub(crate) context_actions: Vec<ContextAction>,
    pub(crate) header_actions: Vec<HeaderAction>,
    pub(crate) keyboard_toolbar_actions: Vec<KeyboardToolbarAction>,
    pub(crate) editor_actions: Vec<MobileEditorAction>,
    pub(crate) editor_actions_revision: u64,
    pub(crate) bound_editor_actions: Option<BoundEditorActions>,
    pub(crate) editor_actions_visible_buf: Vec<bool>,
    pub(crate) visible_edgeless_selection_actions: Vec<usize>,
    #[cfg(test)]
    pub(crate) editor_actions_rebinds: usize,
    sheets: Vec<ContributedSheet>,
    pub(crate) next_sheet_instance: u64,
    pub(crate) active_sheet: Option<ActiveContributedSheet>,
    pub(crate) semantics: Option<SemanticsSlot>,
    stream_ports: Option<StreamPorts>,
    opaque_events: Option<OpaqueEventHub>,
    theme: ShellTheme,
    locale: ShellLocale,
    font_scale: font_scale::FontScaleSlot,
    server_features: ShellServerFeatures,
    server_features_used: Cell<bool>,
    feature_workspace: RefCell<Option<server_features::WorkspaceAccount>>,
    preferences: ShellPreferencesStore,
    live: Rc<RefCell<LiveEditorState>>,
    live_directory: Rc<RefCell<LiveDirectory>>,
    directory_used: Cell<bool>,
    editors_used: Cell<bool>,
    shell: WeakEntity<MobileShellView>,
}

impl Contributions {
    pub(crate) fn new(
        theme: ThemeMode,
        locale: Locale,
        font_scale: f32,
        shell: WeakEntity<MobileShellView>,
        cx: &mut App,
    ) -> Self {
        Self {
            context_actions: Vec::new(),
            header_actions: Vec::new(),
            keyboard_toolbar_actions: Vec::new(),
            editor_actions: Vec::new(),
            editor_actions_revision: 0,
            bound_editor_actions: None,
            editor_actions_visible_buf: Vec::new(),
            visible_edgeless_selection_actions: Vec::new(),
            #[cfg(test)]
            editor_actions_rebinds: 0,
            sheets: Vec::new(),
            next_sheet_instance: 0,
            active_sheet: None,
            semantics: None,
            stream_ports: None,
            opaque_events: None,
            theme: ShellTheme(cx.new(|_| theme)),
            locale: ShellLocale(cx.new(|_| locale)),
            font_scale: font_scale::FontScaleSlot::new(font_scale, cx),
            server_features: ShellServerFeatures::new(cx),
            server_features_used: Cell::new(false),
            feature_workspace: RefCell::new(None),
            preferences: ShellPreferencesStore::in_memory(),
            live: Default::default(),
            live_directory: Default::default(),
            directory_used: Cell::new(false),
            editors_used: Cell::new(false),
            shell,
        }
    }

    /// Whether no contribution UI slot, active sheet, directory handle, or editor handle is active.
    pub(crate) fn is_empty(&self) -> bool {
        self.context_actions.is_empty()
            && self.header_actions.is_empty()
            && self.keyboard_toolbar_actions.is_empty()
            && self.editor_actions.is_empty()
            && self.sheets.is_empty()
            && self.active_sheet.is_none()
            && !self.directory_used.get()
            && !self.editors_used.get()
    }

    pub(crate) fn sheet(&self, id: &str) -> Option<&ContributedSheet> {
        self.sheets.iter().find(|sheet| sheet.id == id)
    }

    pub(crate) fn is_registered_non_sheet_action(&self, id: &str) -> bool {
        self.context_actions.iter().any(|action| action.id == id)
            || self.header_actions.iter().any(|action| action.id == id)
            || self
                .editor_actions
                .iter()
                .any(|action| action.action.id == id)
            || self
                .keyboard_toolbar_actions
                .iter()
                .any(|action| action.id == id)
    }

    pub(crate) fn matches_registered_sheet_prefix(&self, node_id: &str) -> bool {
        self.sheets.iter().any(|sheet| {
            node_id
                .strip_prefix(sheet.id)
                .is_some_and(|rest| rest.starts_with(':') && rest.len() > 1)
        })
    }

    pub(crate) fn set_shell_inputs(
        &self,
        theme: ThemeMode,
        locale: Locale,
        font_scale: f32,
        cx: &mut App,
    ) {
        if self.theme.get(cx) != theme {
            self.theme.0.update(cx, |shown, cx| {
                *shown = theme;
                cx.notify();
            });
        }
        if self.locale.get(cx) != locale {
            self.locale.0.update(cx, |shown, cx| {
                *shown = locale;
                cx.notify();
            });
        }
        self.font_scale.sync(font_scale, cx);
    }
}

impl MobileShellView {
    /// Run `configure` on this shell.
    pub fn configure(&mut self, configure: ShellConfigure) {
        configure(&mut WindowContributions { shell: self });
    }

    /// Attach the host's streamed-response port maker.
    pub fn set_stream_ports(&mut self, ports: StreamPorts) {
        self.contributions.stream_ports = Some(ports);
    }

    /// Attach the host's custom Socket.IO event hub.
    pub fn set_opaque_events(&mut self, hub: OpaqueEventHub) {
        self.contributions.opaque_events = Some(hub);
    }

    /// Load the device settings and bind the native host's shared preference file.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn set_prefs_path(&mut self, path: PathBuf) {
        let prefs = &self.contributions.preferences;
        let expansion_dir = path.with_file_name("mobile-home-expansions");
        prefs.bind_path(path);
        self.state.settings.restore_device_preferences(prefs);
        let scope = self.state.active_workspace().scope.clone();
        self.state.home.bind_expansion_dir(&scope, expansion_dir);
    }

    pub(crate) fn update_device_preferences<R>(
        &mut self,
        update: impl FnOnce(&mut MobileAppState) -> R,
    ) -> R {
        let before = self.state.settings.device_preferences();
        let result = update(&mut self.state);
        self.state
            .settings
            .device_preferences()
            .save_changes(before, &self.contributions.preferences);
        result
    }

    /// The scope of `doc_id` in the active workspace.
    pub(crate) fn doc_scope(&self, doc_id: &str) -> DocScope {
        DocScope {
            account: workspace_account_scope(self.state.active_workspace()),
            workspace_id: self.state.active_workspace_id().to_owned(),
            doc_id: doc_id.to_owned(),
        }
    }

    pub(super) fn workspace_is_accessible(&self, scope: &DocScope) -> bool {
        match &scope.account {
            None => self
                .state
                .workspace_store
                .iter()
                .any(|ws| ws.summary.id == scope.workspace_id && !ws.summary.is_cloud),
            Some(account) => {
                !matches!(
                    self.state.cloud.effective_access(account),
                    AccountAccess::Sealed | AccountAccess::SignedOut
                ) && !self
                    .state
                    .cloud
                    .is_workspace_sealed(account, &scope.workspace_id)
            }
        }
    }

    /// Sync reactive shell inputs (`ShellTheme`, `ShellLocale`, `ShellFontScale`), contributed
    /// sheet lifecycle, accessibility metadata, and cached directory handles before rendering.
    /// Does zero extra per-frame allocations when no contributions are registered.
    #[doc(hidden)]
    pub fn sync_contributions(&mut self, cx: &mut Context<Self>) {
        self.sync_server_features(cx);
        let theme = self.state.resolved_theme();
        let locale = self.state.locale();
        let font_scale = self.state.font_scale;
        self.contributions
            .set_shell_inputs(theme, locale, font_scale, cx);
        if self.contributions.is_empty() {
            return;
        }
        self.sync_contributed_sheet(cx);
        self.sync_live_directory();
        self.sync_contributed_a11y(locale, cx);
    }

    fn sync_contributed_a11y(&mut self, locale: Locale, cx: &App) {
        self.state.contrib_home_header_a11y.clear();
        self.state.contrib_page_header_a11y.clear();
        self.state.contrib_keyboard_toolbar_a11y.clear();
        if !self.contributions.context_actions.is_empty() {
            let doc_id = self.state.page_doc_id().unwrap_or("");
            let scope = self.doc_scope(doc_id);
            self.state.context_actions.clear();
            for action in &self.contributions.context_actions {
                if action.shows(&scope, cx) {
                    self.state.context_actions.push(DocAction::Contributed {
                        id: action.id,
                        label: action.label(locale),
                        icon: action.icon,
                    });
                }
            }
        }
        if !self.contributions.header_actions.is_empty() {
            match &self.state.route {
                crate::MobileRoute::Home => {
                    let scope = self.doc_scope("");
                    for action in &self.contributions.header_actions {
                        if action.surface == HeaderActionSurface::Home && action.shows(&scope, cx) {
                            self.state
                                .contrib_home_header_a11y
                                .push((action.id, action.label(locale)));
                        }
                    }
                }
                crate::MobileRoute::Page(doc_id) => {
                    let scope = self.doc_scope(doc_id);
                    for action in &self.contributions.header_actions {
                        if action.surface == HeaderActionSurface::Page && action.shows(&scope, cx) {
                            self.state
                                .contrib_page_header_a11y
                                .push((action.id, action.label(locale)));
                        }
                    }
                }
                _ => {}
            }
        }
        if !self.contributions.keyboard_toolbar_actions.is_empty()
            && let crate::MobileRoute::Page(doc_id) = &self.state.route
        {
            let scope = self.doc_scope(doc_id);
            for action in &self.contributions.keyboard_toolbar_actions {
                if action.shows(&scope, cx) {
                    self.state
                        .contrib_keyboard_toolbar_a11y
                        .push((action.id, action.label(locale)));
                }
            }
        }
    }

    /// Close the sheet and run the contributed action `id` on the page `doc_id`.
    pub(crate) fn run_context_action(
        &mut self,
        id: &str,
        doc_id: &str,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(action) = self
            .contributions
            .context_actions
            .iter()
            .find(|action| action.id == id)
        else {
            return false;
        };
        let scope = self.doc_scope(doc_id);
        let visible = {
            self.sync_live_directory();
            let _rendering = self.rendering_contributions();
            action.shows(&scope, cx)
        };
        if !visible {
            return false;
        }
        let run = action.run.clone();
        let now = self.now_ms(cx);
        self.state.close_sheet(now);
        cx.defer(move |cx| run(&scope, cx));
        true
    }

    /// Run a contributed header action `id` on `surface`.
    pub(crate) fn run_header_action(
        &mut self,
        surface: HeaderActionSurface,
        id: &str,
        doc_id: &str,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(action) = self
            .contributions
            .header_actions
            .iter()
            .find(|action| action.surface == surface && action.id == id)
        else {
            return false;
        };
        let scope = self.doc_scope(doc_id);
        let visible = {
            self.sync_live_directory();
            let _rendering = self.rendering_contributions();
            action.shows(&scope, cx)
        };
        if !visible {
            return false;
        }
        let run = action.run.clone();
        cx.defer(move |cx| run(&scope, cx));
        true
    }

    /// Run a contributed `KeyboardToolbar` action `id` on `doc_id`.
    pub(crate) fn run_keyboard_toolbar_action(
        &mut self,
        id: &str,
        doc_id: &str,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(action) = self
            .contributions
            .keyboard_toolbar_actions
            .iter()
            .find(|action| action.id == id)
        else {
            return false;
        };
        let scope = self.doc_scope(doc_id);
        let visible = {
            self.sync_live_directory();
            let _rendering = self.rendering_contributions();
            action.shows(&scope, cx)
        };
        if !visible {
            return false;
        }
        let run = action.run.clone();
        cx.defer(move |cx| run(&scope, cx));
        true
    }

    /// Accessibility activation of contributed `DocActions`, header, or `KeyboardToolbar` actions.
    pub(crate) fn perform_context_a11y_action(
        &mut self,
        node_id: &str,
        cx: &mut Context<Self>,
    ) -> bool {
        if !node_id.starts_with(CONTRIBUTED_ID_PREFIX)
            && !node_id.starts_with(EDGELESS_SELECTION_A11Y_PREFIX)
        {
            return false;
        }
        if self.state.active_sheet == MobileSheet::DocActions {
            let Some(doc_id) = self.state.page_doc_id().map(str::to_owned) else {
                return false;
            };
            let listed = self.state.doc_actions(&doc_id).iter().any(|action| {
                matches!(action, DocAction::Contributed { .. }) && action.a11y_id() == node_id
            });
            return listed && self.run_context_action(node_id, &doc_id, cx);
        }
        if self.state.active_sheet != MobileSheet::None {
            return false;
        }
        match self.state.route.clone() {
            crate::MobileRoute::Home => {
                self.run_header_action(HeaderActionSurface::Home, node_id, "", cx)
            }
            crate::MobileRoute::Page(doc_id) => {
                let in_trash = self.state.doc_by_id(&doc_id).is_some_and(|d| d.trashed);
                if in_trash {
                    return false;
                }
                if self.run_header_action(HeaderActionSurface::Page, node_id, &doc_id, cx) {
                    return true;
                }
                if !self.state.page_readonly(&doc_id)
                    && self.state.page_session.keyboard_toolbar_visible
                {
                    if self.run_keyboard_toolbar_action(node_id, &doc_id, cx) {
                        return true;
                    }
                    if let Some(editor) = self.page_editor_entity().cloned()
                        && editor.update(cx, |view, cx| {
                            view.dispatch_keyboard_toolbar_host_action(node_id, cx)
                        })
                    {
                        return true;
                    }
                }
                if !self.state.page_readonly(&doc_id)
                    && self.state.page_view_mode(&doc_id) == crate::state::DocMode::Edgeless
                    && let Some(raw_id) = node_id.strip_prefix(EDGELESS_SELECTION_A11Y_PREFIX)
                    && let Some((action_id, _)) = self
                        .state
                        .contrib_edgeless_selection_a11y
                        .iter()
                        .find(|(id, _)| *id == raw_id)
                        .copied()
                {
                    self.dispatch_edgeless_selection_action(action_id, cx);
                    return true;
                }
                false
            }
            _ => false,
        }
    }
}
