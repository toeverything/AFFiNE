//! Neutral settings contribution slots and read-only scope for desktop shell settings pages.

use std::{
    cell::{Cell, RefCell},
    collections::BTreeSet,
    rc::Rc,
};

use affine_client::{AccountAccess, DEFAULT_CLOUD_SERVER_ID};
use affine_store::{AccountScope, CanonicalOrigin};
use ui::{AnyElement, AnyView, App, FocusHandle, IntoElement, SharedString, Styled, Window};

use super::{
    CONTRIBUTED_ID_PREFIX, ShellLocale, ShellServerFeatures, ShellTheme, WindowContributions,
};
use crate::DesktopShellView;

/// Read-only shell context passed to contributed settings controls.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SettingsScope {
    account: Option<AccountScope>,
    origin: Option<CanonicalOrigin>,
    workspace_id: String,
    session_epoch: Option<u64>,
    server_features: Option<BTreeSet<String>>,
}

impl SettingsScope {
    /// Active signed-in cloud account for the active workspace or shell, if any.
    pub fn account(&self) -> Option<&AccountScope> {
        self.account.as_ref()
    }

    /// Server origin associated with the active workspace, active account, or default server.
    pub fn origin(&self) -> Option<&CanonicalOrigin> {
        self.origin.as_ref()
    }

    /// Active workspace identifier (remote workspace ID when cloud-bound, else local ID).
    pub fn workspace_id(&self) -> &str {
        &self.workspace_id
    }

    /// Whether the server at [`Self::origin`] advertises `feature`.
    ///
    /// Returns `None` when no server origin is known or the server feature set is unknown or
    /// unsupported. Returns `Some(false)` when a known feature set omits `feature`.
    pub fn has_feature(&self, feature: &str) -> Option<bool> {
        self.server_features
            .as_ref()
            .map(|features| features.contains(feature))
    }

    /// Whether `other` refers to the same account, server origin, workspace, and sign-in epoch,
    /// ignoring asynchronous `server_features` updates.
    pub(crate) fn same_identity(&self, other: &Self) -> bool {
        self.account == other.account
            && self.origin == other.origin
            && self.workspace_id == other.workspace_id
            && self.session_epoch == other.session_epoch
    }

    pub(crate) fn session_epoch(&self) -> Option<u64> {
        self.session_epoch
    }
}

/// Anchor position for a contributed settings section.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SettingsSectionAnchor {
    /// Account settings page, immediately after the Storage section.
    AccountAfterStorage,
    /// Account Billing settings page, immediately before the plan/subscription cards.
    BillingBeforePlans,
}

/// Destination page that a contributed settings section can navigate to inside Settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SettingsNavigationTarget {
    /// Account Billing page (`Page::Billing`), when visible for the active account.
    Billing,
}

/// Focusable control registered by a contributed settings section for keyboard `Tab` cycling.
#[derive(Clone)]
pub struct SettingsFocusStop {
    handle: FocusHandle,
    bounds: Rc<Cell<ui::Bounds<ui::Pixels>>>,
}

impl SettingsFocusStop {
    /// Wraps `handle` with per-control bounds tracking for scroll-into-view on keyboard `Tab`.
    pub fn new(handle: FocusHandle) -> Self {
        Self {
            handle,
            bounds: Rc::new(Cell::new(ui::Bounds::default())),
        }
    }

    /// Underlying focus handle of this control.
    pub fn handle(&self) -> &FocusHandle {
        &self.handle
    }

    /// Invisible overlay element that records this control's rendered bounds for scroll reveal.
    ///
    /// Mount as a child of a `.relative()` control wrapper; if omitted, keyboard `Tab` falls
    /// back to revealing the enclosing contributed section wrapper.
    pub fn probe(&self) -> AnyElement {
        let bounds = self.bounds.clone();
        ui::canvas(move |area, _, _| bounds.set(area), |_, (), _, _| {})
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .into_any_element()
    }

    pub(crate) fn bounds(&self) -> &Rc<Cell<ui::Bounds<ui::Pixels>>> {
        &self.bounds
    }
}

/// Read-only context passed when constructing a contributed settings section view.
#[derive(Clone)]
pub struct SettingsSectionContext {
    /// Active signed-in cloud account (`AccountAccess::Active`, `None` otherwise).
    pub account: Option<AccountScope>,
    pub theme: ShellTheme,
    pub locale: ShellLocale,
    pub server_features: ShellServerFeatures,
    /// Navigates to another page within the open Settings modal when that page is visible.
    pub navigate: Rc<dyn Fn(SettingsNavigationTarget, &mut Window, &mut App)>,
    /// Registers focusable controls inside this contributed section in visual Tab order.
    ///
    /// Replaces any previously registered stops for this section instance. May be called
    /// during `build` or `render` as visible controls change.
    pub set_focus_stops: Rc<dyn Fn(&[SettingsFocusStop])>,
}

/// A contributed section view mounted at a [`SettingsSectionAnchor`] inside Settings.
#[derive(Clone)]
pub struct SettingsSection {
    /// Starts with [`CONTRIBUTED_ID_PREFIX`] and is unique among contributed settings sections.
    pub id: &'static str,
    /// Whether the section shows for `scope`. `None` shows it whenever its anchor page renders.
    pub visible: Option<Rc<dyn Fn(&SettingsScope, &App) -> bool>>,
    /// Builds the section view once per Settings open cycle and account/session epoch.
    pub build: Rc<dyn Fn(SettingsSectionContext, &mut Window, &mut App) -> AnyView>,
}

impl SettingsSection {
    pub(crate) fn shows(&self, scope: &SettingsScope, app: &App) -> bool {
        self.visible
            .as_ref()
            .is_none_or(|visible| visible(scope, app))
    }
}

pub(crate) struct CachedSettingsSection {
    open_gen: u64,
    account: Option<AccountScope>,
    session_epoch: Option<u64>,
    pub(crate) view: AnyView,
    pub(crate) focus_stops: Rc<RefCell<Vec<SettingsFocusStop>>>,
}

impl CachedSettingsSection {
    pub(crate) fn new(
        open_gen: u64,
        account: Option<AccountScope>,
        session_epoch: Option<u64>,
        view: AnyView,
        focus_stops: Rc<RefCell<Vec<SettingsFocusStop>>>,
    ) -> Self {
        Self {
            open_gen,
            account,
            session_epoch,
            view,
            focus_stops,
        }
    }

    pub(crate) fn matches(
        &self,
        open_gen: u64,
        account: Option<&AccountScope>,
        session_epoch: Option<u64>,
    ) -> bool {
        self.open_gen == open_gen
            && self.account.as_ref() == account
            && self.session_epoch == session_epoch
    }

    pub(crate) fn cache_key(&self) -> (u64, Option<AccountScope>, Option<u64>) {
        (self.open_gen, self.account.clone(), self.session_epoch)
    }
}

/// Confirmation dialog copy shown before committing a contributed settings toggle.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SettingsToggleConfirm {
    pub title: SharedString,
    pub body: SharedString,
    pub confirm_label: SharedString,
    pub destructive: bool,
}

/// Current presentation and optional confirmation metadata of a contributed settings toggle.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToggleState {
    pub label: SharedString,
    pub description: SharedString,
    pub checked: bool,
    pub confirm: Option<SettingsToggleConfirm>,
}

/// A contributed boolean toggle row rendered at the start of `Editor -> General`.
#[derive(Clone)]
pub struct SettingsToggle {
    /// Starts with [`CONTRIBUTED_ID_PREFIX`] and is unique among contributed toggles.
    pub id: &'static str,
    /// Reads the current row state for `scope` and `locale`, or `None` to hide the row.
    pub read: Rc<dyn Fn(&SettingsScope, ShellLocale, &App) -> Option<ToggleState>>,
    /// Commits the next boolean state. Returning `true` closes Settings and refreshes
    /// contributed views and visibility.
    pub commit: Rc<dyn Fn(bool, &mut App) -> bool>,
    /// Contributed sidebar tab IDs whose unmounted document views are evicted when this toggle
    /// commits. An empty slice leaves unmounted tab caches intact.
    pub invalidates_tabs: &'static [&'static str],
}

impl WindowContributions<'_> {
    /// Register a contributed toggle row at the start of `Editor -> General`.
    ///
    /// A toggle with the same ID replaces the previous registration. A toggle whose ID does not
    /// start with [`CONTRIBUTED_ID_PREFIX`] is ignored.
    pub fn add_editor_general_toggle(&mut self, row: SettingsToggle) {
        if !row.id.starts_with(CONTRIBUTED_ID_PREFIX) {
            return;
        }
        let contributions = &mut self.shell.contributions;
        contributions.editor_general_toggle_gen =
            contributions.editor_general_toggle_gen.wrapping_add(1);
        let reg_gen = contributions.editor_general_toggle_gen;
        contributions
            .editor_general_toggles
            .retain(|(_, known)| known.id != row.id);
        contributions.editor_general_toggles.push((reg_gen, row));
        self.ensure_server_features_requested();
    }

    /// Register a contributed settings section at `anchor`.
    ///
    /// A section with the same ID replaces the previous registration and drops its cached view.
    /// A section whose ID does not start with [`CONTRIBUTED_ID_PREFIX`] is ignored.
    pub fn add_settings_section(
        &mut self,
        anchor: SettingsSectionAnchor,
        section: SettingsSection,
    ) {
        if !section.id.starts_with(CONTRIBUTED_ID_PREFIX) {
            return;
        }
        let contributions = &mut self.shell.contributions;
        contributions.settings_section_gen = contributions.settings_section_gen.wrapping_add(1);
        let reg_gen = contributions.settings_section_gen;
        contributions
            .settings_sections
            .retain(|(_, _, known, _)| known.id != section.id);
        contributions
            .settings_sections
            .push((reg_gen, anchor, section, None));
        self.ensure_server_features_requested();
    }
}

impl DesktopShellView {
    /// Build the read-only settings scope for the active workspace and server origin.
    pub(crate) fn settings_scope(&self) -> SettingsScope {
        let (ws_account, workspace_id) = self.active_workspace_scope_parts();
        let usable = |scope: &&AccountScope| {
            !matches!(
                self.cloud.access(scope),
                AccountAccess::Sealed | AccountAccess::SignedOut
            )
        };
        let account = ws_account
            .filter(usable)
            .or_else(|| self.cloud.active_scope.as_ref().filter(usable))
            .cloned();
        let session_epoch = account
            .as_ref()
            .and_then(|scope| self.cloud.session_epochs.get(scope).copied());
        let origin = account
            .as_ref()
            .map(|scope| scope.origin.clone())
            .or_else(|| ws_account.map(|scope| scope.origin.clone()))
            .or_else(|| {
                self.cloud
                    .servers
                    .iter()
                    .find(|entry| entry.id == DEFAULT_CLOUD_SERVER_ID || entry.built_in)
                    .or_else(|| self.cloud.servers.first())
                    .and_then(|entry| CanonicalOrigin::parse(&entry.base_url).ok())
            });
        let server_features = origin.as_ref().and_then(|origin| {
            let entry = self
                .cloud
                .servers
                .iter()
                .find(|entry| entry.base_url == origin.as_str())?;
            Some(entry.feature_names()?.map(str::to_owned).collect())
        });
        SettingsScope {
            account,
            origin,
            workspace_id: workspace_id.to_owned(),
            session_epoch,
            server_features,
        }
    }

    /// Build the read-only settings scope for a contributed settings section at `anchor`.
    ///
    /// Account-scoped anchors bind strictly to `cloud.active_scope` when `AccountAccess::Active`,
    /// never falling back to a workspace binding or allowing locked/reauth accounts.
    pub(crate) fn settings_section_scope(&self, anchor: SettingsSectionAnchor) -> SettingsScope {
        match anchor {
            SettingsSectionAnchor::AccountAfterStorage
            | SettingsSectionAnchor::BillingBeforePlans => {
                let (_, workspace_id) = self.active_workspace_scope_parts();
                let account = self
                    .cloud
                    .active_scope
                    .as_ref()
                    .filter(|scope| self.cloud.access(scope) == AccountAccess::Active)
                    .cloned();
                let session_epoch = account
                    .as_ref()
                    .and_then(|scope| self.cloud.session_epochs.get(scope).copied());
                let origin = account.as_ref().map(|scope| scope.origin.clone());
                let server_features = origin.as_ref().and_then(|origin| {
                    let entry = self
                        .cloud
                        .servers
                        .iter()
                        .find(|entry| entry.base_url == origin.as_str())?;
                    Some(entry.feature_names()?.map(str::to_owned).collect())
                });
                SettingsScope {
                    account,
                    origin,
                    workspace_id: workspace_id.to_owned(),
                    session_epoch,
                    server_features,
                }
            }
        }
    }
}
