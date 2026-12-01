//! Open the cloud workspace of the last visit again at the start.
//!
//! The host keeps one record: the origin, the user, and the workspace of the cloud workspace that
//! the user opened last. It holds no credential. Only an explicit choice writes it: the user opens
//! a cloud workspace, or a workspace moves into the cloud. A choice of a local workspace, a
//! sign-out of the account, and a leave or delete of the workspace remove it. The local workspace
//! that the shell shows at the start never changes it.
//!
//! At the start the shell waits for the catalog of the account. A `?workspace=` link wins over
//! the record. A workspace or account change ends the wait. A page visit ends an automatic
//! restore, but a workspace the user explicitly chose can still open.

use std::rc::Rc;

use affine_client::{auth::AccountAccess, remote::RemoteWorkspace};
use affine_store::{AccountScope, CanonicalOrigin};
use serde_json::{Value, json};
use ui::Context;

use super::{
    WorkspaceLinkDestination, WorkspaceLinkRoute, WorkspaceLinkVisit, cloud_shell_workspace_id,
    controller::DesktopCloud,
};
use crate::{DesktopRoute, DesktopShellView, WorkspaceKind};

/// The storage of the host for the record of the last cloud workspace.
pub trait LastWorkspaceStore {
    /// The stored record, or `None`.
    fn load(&self) -> Option<String>;
    /// Store `value`, or remove the record for `None`. A storage error keeps the old record.
    fn save(&self, value: Option<&str>);
}

const RECORD_VERSION: u64 = 1;
const RESTORE_WAIT_MS: i64 = 30_000;

/// The cloud workspace that the user opened last.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LastCloudWorkspace {
    pub scope: AccountScope,
    pub workspace_id: String,
}

impl LastCloudWorkspace {
    pub fn encode(&self) -> String {
        json!({
            "version": RECORD_VERSION,
            "origin": self.scope.origin.as_str(),
            "userId": self.scope.user_id,
            "workspaceId": self.workspace_id,
        })
        .to_string()
    }

    /// Read a stored record. A record of another version, or one that does not parse, reads as
    /// `None`.
    pub fn decode(raw: &str) -> Option<Self> {
        let value: Value = serde_json::from_str(raw).ok()?;
        if value.get("version")?.as_u64()? != RECORD_VERSION {
            return None;
        }
        let text = |key| {
            value
                .get(key)
                .and_then(Value::as_str)
                .filter(|text| !text.is_empty())
        };
        Some(Self {
            scope: AccountScope {
                origin: CanonicalOrigin::parse(text("origin")?).ok()?,
                user_id: text("userId")?.to_owned(),
            },
            workspace_id: text("workspaceId")?.to_owned(),
        })
    }
}

/// The workspace that the start waits to open.
#[derive(Clone, Debug, PartialEq, Eq)]
enum RestoreTarget {
    /// The stored record of the last cloud workspace.
    Last(LastCloudWorkspace),
    /// The cloud shell ID of a `?workspace=` link.
    Link(String),
    /// The server and remote workspace ID of a native desktop link.
    Native {
        origin: CanonicalOrigin,
        id: String,
        account: Option<LinkAccount>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct LinkAccount {
    scope: AccountScope,
    epoch: u64,
    selected: Option<AccountScope>,
}

/// The route of a `?workspace=` link of a cloud workspace. The shell opens it once the start
/// mounted that workspace.
#[derive(Default)]
pub(crate) struct CloudLinkRoute {
    pub(crate) doc: Option<String>,
    pub(crate) mode: Option<crate::split_view::DocViewMode>,
    pub(crate) tag: Option<String>,
    pub(crate) collection: Option<String>,
    pub(crate) reveal: Option<crate::workbench::BlockReveal>,
    pub(crate) visit_seq: Option<u64>,
    pub(crate) native: Option<NativeCloudLinkRoute>,
}

pub(crate) struct NativeCloudLinkRoute {
    pub(super) route: WorkspaceLinkRoute,
    deadline_ms: i64,
    selected_scope: Option<AccountScope>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum RestoreMode {
    Waiting,
    Abandoned,
    Explicit,
}

/// The wait of the start for the catalog that holds its workspace.
pub(crate) struct WorkspaceRestore {
    target: RestoreTarget,
    /// The route of the link of the start.
    route: Option<CloudLinkRoute>,
    visit: WorkspaceLinkVisit,
    deadline_ms: Option<i64>,
    opening: bool,
    pub(super) mode: RestoreMode,
}

/// The record port and the `?workspace=` link that a host gives with its cloud.
pub(super) struct RestoreRequest {
    pub(super) store: Rc<dyn LastWorkspaceStore>,
    pub(super) link: Option<String>,
}

impl DesktopCloud {
    /// Keep the record of the last cloud workspace in `store`. `link` is the workspace of the
    /// `?workspace=` link of the start.
    pub fn with_last_workspace(
        mut self,
        store: Rc<dyn LastWorkspaceStore>,
        link: Option<String>,
    ) -> Self {
        self.restore_request = Some(RestoreRequest { store, link });
        self
    }
}

impl DesktopShellView {
    /// Open an allowlisted local workspace, or wait for a signed-in server to list the target.
    pub fn open_desktop_workspace_link(
        &mut self,
        id: &str,
        origin: Option<CanonicalOrigin>,
        route: WorkspaceLinkRoute,
        cx: &mut Context<Self>,
    ) -> bool {
        let input_protected = self.tab_input_needs_protection(cx);
        if input_protected && matches!(route.destination, WorkspaceLinkDestination::Settings) {
            return false;
        }
        let local =
            if input_protected {
                let active = self.state.store.active_workspace();
                (active.id == id && active.kind == WorkspaceKind::Local)
                    .then_some(self.state.store.active_workspace_idx)
            } else if self.ensure_stored_workspace(id) {
                self.state.store.workspaces.iter().position(|workspace| {
                    workspace.id == id && workspace.kind == WorkspaceKind::Local
                })
            } else {
                None
            };
        if let Some(index) = local {
            let changes_workspace = self.state.store.active_workspace_idx != index;
            if changes_workspace {
                self.select_local_workspace(index, false, cx);
            }
            if self.state.store.active_workspace().id != id {
                return false;
            }
            self.apply_active_stored_changes();
            let opened = self.apply_workspace_link_route(&route);
            if opened {
                if !changes_workspace {
                    self.note_user_navigation();
                }
                self.sync_editors(cx);
                cx.notify();
            }
            return opened;
        }

        let Some(origin) = origin.filter(|_| self.cloud_available()) else {
            return false;
        };
        let account = self.link_account(&origin);
        if input_protected
            && (!self.keeps_bound_link_context(id, account.as_ref())
                || self.has_stored_local_workspace(id))
        {
            return false;
        }
        let workspace = if self.cloud.busy {
            None
        } else {
            let Some(account) = &account else {
                return false;
            };
            let Some(workspace) = self.cloud.native_link_workspace(&account.scope, id) else {
                return false;
            };
            Some((account.scope.clone(), workspace.clone()))
        };
        self.note_user_navigation();
        let deadline = self.cloud_now_ms().saturating_add(RESTORE_WAIT_MS);
        self.cloud.restore = Some(WorkspaceRestore {
            target: RestoreTarget::Native {
                origin,
                id: id.to_owned(),
                account,
            },
            route: Some(CloudLinkRoute {
                native: Some(NativeCloudLinkRoute {
                    route,
                    deadline_ms: deadline,
                    selected_scope: None,
                }),
                ..Default::default()
            }),
            visit: self.workspace_link_visit(),
            deadline_ms: Some(deadline),
            opening: false,
            mode: RestoreMode::Waiting,
        });
        if let Some((scope, workspace)) = workspace {
            self.open_workspace_restore(scope, workspace, cx);
        }
        true
    }

    fn link_account(&self, origin: &CanonicalOrigin) -> Option<LinkAccount> {
        let mut matches = self.cloud.access.iter().filter_map(|(scope, access)| {
            (&scope.origin == origin && *access == AccountAccess::Active).then_some(scope)
        });
        let selected = self.cloud.active_scope.as_ref();
        let scope = if let Some(scope) = selected.filter(|scope| {
            &scope.origin == origin && self.cloud.access(scope) == AccountAccess::Active
        }) {
            scope
        } else {
            let scope = matches.next()?;
            if matches.next().is_some() {
                return None;
            }
            scope
        };
        Some(LinkAccount {
            scope: scope.clone(),
            epoch: *self.cloud.session_epochs.get(scope)?,
            selected: selected.cloned(),
        })
    }

    fn keeps_bound_link_context(&self, id: &str, account: Option<&LinkAccount>) -> bool {
        account.is_some_and(|account| {
            self.cloud.active_scope.as_ref() == Some(&account.scope)
                && self.is_bound_to(&account.scope, id)
        })
    }

    fn workspace_restore_input_needs_protection(
        &self,
        restore: &WorkspaceRestore,
        cx: &ui::App,
    ) -> bool {
        let (RestoreTarget::Native { id, account, .. }, Some(native)) = (
            &restore.target,
            restore
                .route
                .as_ref()
                .and_then(|route| route.native.as_ref()),
        ) else {
            return false;
        };
        let keeps_context = self.keeps_bound_link_context(id, account.as_ref());
        self.workspace_link_input_needs_protection(&native.route, !keeps_context, cx)
    }

    /// Start to wait for the workspace of the link, else for the last cloud workspace.
    pub(super) fn begin_workspace_restore(
        &mut self,
        request: RestoreRequest,
        cx: &mut Context<Self>,
    ) {
        let active = self.state.store.active_workspace().id.clone();
        let target = match request.link {
            // A link of a local workspace opened it, and a link of an unknown one wins over the
            // record too.
            Some(link) => {
                (link != active && link.starts_with("cloud-")).then_some(RestoreTarget::Link(link))
            }
            None => (request.store.load())
                .and_then(|raw| LastCloudWorkspace::decode(&raw))
                .map(RestoreTarget::Last),
        };
        self.cloud.last_workspace = Some(request.store);
        let link_route = self.cloud.link_route.take();
        self.cloud.restore = target.map(|target| WorkspaceRestore {
            route: link_route
                .filter(|(link, _)| target == RestoreTarget::Link(link.clone()))
                .map(|(_, route)| route),
            target,
            visit: WorkspaceLinkVisit {
                nav_gen: self.cloud.nav_gen,
                start: None,
            },
            deadline_ms: Some(self.cloud_now_ms().saturating_add(RESTORE_WAIT_MS)),
            opening: false,
            mode: RestoreMode::Waiting,
        });
        // The mount opens the stored tabs of the local workspaces after the host attached the
        // cloud. The start route is the one that the user sees once the mount finished.
        let shell = cx.weak_entity();
        cx.defer(move |cx| {
            let _ = shell.update(cx, |this, _| {
                let start = this.workspace_link_visit().start;
                if let Some(restore) = &mut this.cloud.restore
                    && restore.visit.start.is_none()
                {
                    restore.visit.start = start;
                }
            });
        });
    }

    /// Keep the route of the `?workspace=` link of cloud workspace `link` until the start opens
    /// that workspace.
    pub(crate) fn keep_cloud_link_route(&mut self, link: String, route: CloudLinkRoute) {
        self.cloud.link_route = Some((link, route));
    }

    /// Whether the start still waits to open a cloud workspace. A navigation of the user ends
    /// the wait. While it waits, the page keeps its link: a reload must find the same start.
    pub(crate) fn poll_workspace_restore_waiting(&mut self) -> bool {
        self.cancel_cloud_link_route_if_left();
        let Some(restore) = &self.cloud.restore else {
            return false;
        };
        let (nav_gen, opening, mode) = (restore.visit.nav_gen, restore.opening, restore.mode);
        if !self.restore_is_current(nav_gen) || self.restore_wait_expired() {
            // Keep an open that the user can still choose while its answer is out.
            if opening && nav_gen == self.cloud.nav_gen {
                if let Some(restore) = &mut self.cloud.restore {
                    restore.mode = RestoreMode::Abandoned;
                }
            } else {
                self.cloud.restore = None;
            }
            return false;
        }
        mode == RestoreMode::Waiting
    }

    /// A navigation of the user: the start no longer opens its workspace.
    pub(super) fn note_user_navigation(&mut self) {
        self.cloud.nav_gen = self.cloud.nav_gen.wrapping_add(1);
        self.cloud.restore = None;
        self.cloud.pending_link_route = None;
    }

    /// Keep pending links within the sign-in that received them.
    pub(super) fn note_sign_in(&mut self, scope: &AccountScope) {
        let old_restore =
            self.cloud
                .restore
                .as_ref()
                .is_some_and(|restore| match &restore.target {
                    RestoreTarget::Last(last) => last.scope != *scope,
                    RestoreTarget::Native { .. } => true,
                    RestoreTarget::Link(_) => false,
                });
        let old_route = self
            .cloud
            .pending_link_route
            .as_ref()
            .is_some_and(|(_, _, route)| route.native.is_some());
        if old_restore || old_route {
            self.note_user_navigation();
        }
    }

    fn restore_is_current(&self, nav_gen: u64) -> bool {
        self.cloud.restore.as_ref().is_some_and(|restore| {
            restore.visit.nav_gen == nav_gen
                && match restore.mode {
                    RestoreMode::Explicit => self.cloud.nav_gen == nav_gen,
                    RestoreMode::Abandoned => false,
                    RestoreMode::Waiting => self.workspace_link_visit_is_current(&restore.visit),
                }
                && match &restore.target {
                    RestoreTarget::Native {
                        origin,
                        account: Some(account),
                        ..
                    } => self.link_account(origin).as_ref() == Some(account),
                    _ => true,
                }
        })
    }

    fn restore_wait_expired(&mut self) -> bool {
        let now = self.cloud_now_ms();
        let Some(restore) = &mut self.cloud.restore else {
            return false;
        };
        if restore.mode != RestoreMode::Waiting {
            return false;
        }
        let access = &self.cloud.access;
        let reauth =
            |scope: &AccountScope| access.get(scope) == Some(&AccountAccess::ReauthRequired);
        let waiting_for_sign_in = match &restore.target {
            RestoreTarget::Last(last) => reauth(&last.scope),
            RestoreTarget::Link(link)
                if access
                    .values()
                    .any(|mode| *mode == AccountAccess::ReauthRequired) =>
            {
                self.cloud.accounts.iter().any(|(scope, account)| {
                    reauth(scope)
                        && account.workspaces.iter().any(|workspace| {
                            cloud_shell_workspace_id(scope, &workspace.id) == *link
                        })
                }) || self
                    .cloud
                    .last_workspace
                    .as_ref()
                    .and_then(|store| store.load())
                    .and_then(|raw| LastCloudWorkspace::decode(&raw))
                    .is_some_and(|last| {
                        reauth(&last.scope)
                            && cloud_shell_workspace_id(&last.scope, &last.workspace_id) == *link
                    })
            }
            RestoreTarget::Link(_) | RestoreTarget::Native { .. } => false,
        };
        if waiting_for_sign_in {
            restore.deadline_ms = None;
            return false;
        }
        now >= *restore
            .deadline_ms
            .get_or_insert(now.saturating_add(RESTORE_WAIT_MS))
    }

    /// Use the in-flight open when the user chooses the workspace of the start.
    pub(super) fn choose_opening_workspace(&mut self, scope: &AccountScope, id: &str) -> bool {
        let Some(restore) = &mut self.cloud.restore else {
            return false;
        };
        let same = match &restore.target {
            RestoreTarget::Last(last) => last.scope == *scope && last.workspace_id == id,
            RestoreTarget::Link(link) => *link == cloud_shell_workspace_id(scope, id),
            RestoreTarget::Native {
                id: target,
                account,
                ..
            } => {
                target == id
                    && account
                        .as_ref()
                        .is_some_and(|account| &account.scope == scope)
            }
        };
        if !restore.opening || !same || restore.visit.nav_gen != self.cloud.nav_gen {
            return false;
        }
        restore.mode = RestoreMode::Explicit;
        restore.route = None;
        self.cloud.pending_link_route = None;
        true
    }

    /// Store `workspace` as the last cloud workspace.
    pub(super) fn remember_cloud_workspace(&self, scope: &AccountScope, workspace_id: &str) {
        if let Some(store) = &self.cloud.last_workspace {
            let last = LastCloudWorkspace {
                scope: scope.clone(),
                workspace_id: workspace_id.to_owned(),
            };
            store.save(Some(&last.encode()));
        }
    }

    /// Remove the record when `matches` accepts it.
    pub(super) fn forget_cloud_workspace(&self, matches: impl Fn(&LastCloudWorkspace) -> bool) {
        let Some(store) = &self.cloud.last_workspace else {
            return;
        };
        let stored = store.load();
        let last = stored.as_deref().map(LastCloudWorkspace::decode);
        // A record that does not parse never opens a workspace: remove it too.
        if stored.is_some()
            && last
                .as_ref()
                .is_none_or(|last| last.as_ref().is_none_or(&matches))
        {
            store.save(None);
        }
    }

    /// Open the workspace of the start once its account is active and its catalog holds it.
    pub(super) fn resume_workspace_restore(&mut self, cx: &mut Context<Self>) {
        let Some(restore) = &self.cloud.restore else {
            return;
        };
        let nav_gen = restore.visit.nav_gen;
        if restore.opening {
            return;
        }
        if self.workspace_restore_input_needs_protection(restore, cx)
            || !self.restore_is_current(nav_gen)
            || self.restore_wait_expired()
        {
            self.cloud.restore = None;
            return;
        }
        if self.cloud_runtime.is_none() || self.cloud.busy {
            return;
        }
        let cloud = &self.cloud;
        let Some(restore) = &cloud.restore else {
            return;
        };
        let active = |scope: &AccountScope| cloud.access(scope) == AccountAccess::Active;
        let loaded = |scope: &AccountScope| active(scope) && cloud.loaded_catalogs.contains(scope);
        let found = match &restore.target {
            RestoreTarget::Last(last) => {
                if !loaded(&last.scope) {
                    return;
                }
                let workspaces = cloud.accounts.get(&last.scope).map(|a| &a.workspaces[..]);
                let found = (workspaces.unwrap_or_default().iter())
                    .find(|workspace| workspace.id == last.workspace_id);
                if found.is_none() {
                    // The server listed the workspaces of the account without it.
                    let last = last.clone();
                    self.cloud.restore = None;
                    self.forget_cloud_workspace(|stored| *stored == last);
                    return;
                }
                found.map(|workspace| (last.scope.clone(), workspace.clone()))
            }
            RestoreTarget::Link(link) => {
                let found = (cloud.accounts.iter())
                    .filter(|(scope, _)| loaded(scope))
                    .flat_map(|(scope, account)| account.workspaces.iter().map(move |w| (scope, w)))
                    .find(|(scope, workspace)| {
                        cloud_shell_workspace_id(scope, &workspace.id) == *link
                    })
                    .map(|(scope, workspace)| (scope.clone(), workspace.clone()));
                let waiting = (cloud.access.keys()).any(|scope| active(scope) && !loaded(scope));
                // The record of the link names a workspace that its listed catalog left out.
                let stale = (cloud.last_workspace.as_ref())
                    .and_then(|store| store.load())
                    .and_then(|raw| LastCloudWorkspace::decode(&raw))
                    .filter(|last| {
                        cloud_shell_workspace_id(&last.scope, &last.workspace_id) == *link
                            && loaded(&last.scope)
                    });
                if found.is_none() {
                    if let Some(stale) = stale {
                        self.forget_cloud_workspace(|last| *last == stale);
                    }
                    if !waiting && cloud.access.keys().any(active) {
                        self.cloud.restore = None;
                    }
                    return;
                }
                found
            }
            RestoreTarget::Native {
                origin,
                id,
                account,
            } => {
                let Some(account) = account.clone().or_else(|| self.link_account(origin)) else {
                    self.cloud.restore = None;
                    return;
                };
                let scope = &account.scope;
                let Some(workspace) = cloud.native_link_workspace(scope, id).cloned() else {
                    self.cloud.restore = None;
                    return;
                };
                let scope = scope.clone();
                if let Some(WorkspaceRestore {
                    target:
                        RestoreTarget::Native {
                            account: pinned, ..
                        },
                    ..
                }) = &mut self.cloud.restore
                {
                    *pinned = Some(account);
                }
                Some((scope, workspace))
            }
        };
        let Some((scope, workspace)) = found else {
            return;
        };
        self.open_workspace_restore(scope, workspace, cx);
    }

    fn open_workspace_restore(
        &mut self,
        scope: AccountScope,
        workspace: RemoteWorkspace,
        cx: &mut Context<Self>,
    ) {
        if self
            .cloud
            .restore
            .as_ref()
            .is_some_and(|restore| matches!(restore.target, RestoreTarget::Native { .. }))
            && self.is_bound_to(&scope, &workspace.id)
        {
            if let Some(restore) = self.cloud.restore.take() {
                self.open_cloud_link_route(restore);
                self.sync_editors(cx);
                cx.notify();
            }
        } else if let Some(restore) = &mut self.cloud.restore {
            restore.opening = true;
            let nav_gen = restore.visit.nav_gen;
            self.open_cloud_workspace(scope, workspace.id, workspace.name, Some(nav_gen), cx);
        }
    }

    /// The answer of an open for the start: whether the user stayed where the start left them.
    /// The wait stays until the mount took the workspace, so the mount keeps the link of the
    /// page.
    pub(super) fn finish_workspace_restore(&mut self, nav_gen: u64, cx: &ui::App) -> bool {
        let current =
            self.restore_is_current(nav_gen)
                && self.cloud.restore.as_ref().is_some_and(|restore| {
                    !self.workspace_restore_input_needs_protection(restore, cx)
                })
                && !self.restore_wait_expired();
        if !current
            && self
                .cloud
                .restore
                .as_ref()
                .is_some_and(|restore| restore.visit.nav_gen == nav_gen)
        {
            self.cloud.restore = None;
        }
        current
    }

    /// Open the route of the link of the start in the cloud workspace that it mounted. A route
    /// whose document the replica does not hold yet waits for the replica.
    pub(super) fn open_cloud_link_route(&mut self, restore: WorkspaceRestore) {
        let Some(mut route) = restore.route else {
            return;
        };
        if !self.apply_cloud_link_route(&mut route) {
            if let Some(native) = &mut route.native {
                native.selected_scope = self.cloud.active_scope.clone();
            }
            let (workspace, shown, visit_seq) = self.cloud_restore_navigation();
            route.visit_seq = visit_seq;
            self.cloud.pending_link_route = Some((workspace.to_owned(), shown.clone(), route));
        }
    }

    /// Open the route of the link that waits for the replica, while the user stays on the route
    /// of the mount. Returns `true` when it opened the route.
    pub(super) fn retry_cloud_link_route(&mut self, cx: &ui::App) -> bool {
        self.cancel_cloud_link_route_if_left();
        let Some((workspace, shown, mut route)) = self.cloud.pending_link_route.take() else {
            return false;
        };
        if let Some(native) = &route.native {
            let changes_scope =
                self.cloud.binding.as_ref().is_some_and(|binding| {
                    self.cloud.active_scope.as_ref() != Some(&binding.scope)
                });
            if self.workspace_link_input_needs_protection(&native.route, changes_scope, cx) {
                return false;
            }
        }
        if self.apply_cloud_link_route(&mut route) {
            return true;
        }
        self.cloud.pending_link_route = Some((workspace, shown, route));
        false
    }

    pub(super) fn cancel_cloud_link_route_if_left(&mut self) {
        if self
            .cloud
            .pending_link_route
            .as_ref()
            .is_some_and(|(workspace, shown, route)| {
                self.cloud_restore_navigation() != (workspace.as_str(), shown, route.visit_seq)
                    || route.native.as_ref().is_some_and(|native| {
                        self.cloud_now_ms() >= native.deadline_ms
                            || self.cloud.active_scope != native.selected_scope
                            || self.cloud.active_access(workspace) != Some(AccountAccess::Active)
                    })
            })
        {
            self.cloud.pending_link_route = None;
        }
    }

    fn apply_cloud_link_route(&mut self, route: &mut CloudLinkRoute) -> bool {
        if let Some(opened) = self.open_missing_link_doc(route) {
            return opened;
        }
        if let Some(native) = &route.native {
            let link = &native.route;
            if self.workspace_link_doc_to_hydrate(link).is_some() {
                return false;
            }
            match &link.destination {
                WorkspaceLinkDestination::Workbench(DesktopRoute::Tag(tag))
                    if self.state.store.views().tag(tag).is_none() =>
                {
                    return false;
                }
                WorkspaceLinkDestination::Workbench(DesktopRoute::Collection(id))
                    if !self
                        .state
                        .store
                        .collections
                        .iter()
                        .any(|collection| collection.id == *id) =>
                {
                    return false;
                }
                _ => {}
            }
            let opened = self.apply_workspace_link_route(link);
            if opened && let Some(binding) = &self.cloud.binding {
                self.cloud.active_scope = Some(binding.scope.clone());
            }
            return opened;
        }
        if let Some(doc) = &route.doc {
            let Some(default_mode) = self.state.openable_doc_mode(doc) else {
                return false;
            };
            let scope = self.state.current_scope();
            let target = DesktopRoute::Doc(doc.clone());
            let mode = route.mode.unwrap_or(default_mode);
            self.state
                .split
                .active_mut()
                .navigate(scope, target, Some(mode));
            if let Some(reveal) = route.reveal.take() {
                let workspace = self.state.store.active_workspace().id.clone();
                self.queue_block_reveal(workspace, doc.clone(), reveal);
            }
            return true;
        }
        if let Some(tag) = &route.tag {
            if self.state.store.views().tag(tag).is_none() {
                return false;
            }
            self.state
                .navigate_active_pane(DesktopRoute::Tag(tag.clone()));
            return true;
        }
        if let Some(id) = &route.collection {
            if !(self.state.store.collections.iter()).any(|collection| collection.id == *id) {
                return false;
            }
            self.state
                .navigate_active_pane(DesktopRoute::Collection(id.clone()));
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_record_reads_back_and_a_damaged_or_other_version_record_reads_as_none() {
        let last = LastCloudWorkspace {
            scope: AccountScope {
                origin: CanonicalOrigin::parse("https://app.affine.pro").expect("origin"),
                user_id: "lin".into(),
            },
            workspace_id: "ws-1".into(),
        };
        assert_eq!(
            LastCloudWorkspace::decode(&last.encode()),
            Some(last.clone())
        );
        let full = r#"{"version":1,"origin":"https://app.affine.pro","userId":"lin","workspaceId":"ws-1"}"#;
        for (raw, expected) in [
            (full, Some(last)),
            ("", None),
            ("not json", None),
            ("null", None),
            ("[]", None),
            (
                r#"{"version":2,"origin":"https://app.affine.pro","userId":"lin","workspaceId":"ws-1"}"#,
                None,
            ),
            (
                r#"{"origin":"https://app.affine.pro","userId":"lin","workspaceId":"ws-1"}"#,
                None,
            ),
            (
                r#"{"version":1,"origin":"https://app.affine.pro","userId":"","workspaceId":"ws-1"}"#,
                None,
            ),
            (
                r#"{"version":1,"origin":"https://app.affine.pro","userId":"lin","workspaceId":7}"#,
                None,
            ),
            (
                r#"{"version":1,"origin":"not an origin","userId":"lin","workspaceId":"ws-1"}"#,
                None,
            ),
        ] {
            assert_eq!(LastCloudWorkspace::decode(raw), expected, "{raw}");
        }
    }
}
