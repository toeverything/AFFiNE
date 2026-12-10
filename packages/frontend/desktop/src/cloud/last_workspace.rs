//! Open the cloud workspace of the last visit again at the start.
//!
//! The host keeps one record: the origin, the user, and the workspace of the cloud workspace that
//! the user opened last. It holds no credential. Only an explicit choice writes it: the user opens
//! a cloud workspace, or a workspace moves into the cloud. A choice of a local workspace, a
//! sign-out of the account, and a leave or delete of the workspace remove it. The local workspace
//! that the shell shows at the start never changes it.
//!
//! At the start the shell waits for the catalog of the account. A `?workspace=` link wins over
//! the record. Each navigation of the user (another workspace, another page, a sign-in of another
//! account, or a sign-out) increments the navigation generation and drops the wait, so the shell
//! never pulls the user back into the workspace.

use std::rc::Rc;

use affine_client::auth::AccountAccess;
use affine_store::{AccountScope, CanonicalOrigin};
use serde_json::{Value, json};
use ui::Context;

use super::{cloud_shell_workspace_id, controller::DesktopCloud};
use crate::{DesktopRoute, DesktopShellView};

/// The storage of the host for the record of the last cloud workspace.
pub trait LastWorkspaceStore {
    /// The stored record, or `None`.
    fn load(&self) -> Option<String>;
    /// Store `value`, or remove the record for `None`. A storage error keeps the old record.
    fn save(&self, value: Option<&str>);
}

const RECORD_VERSION: u64 = 1;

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
}

/// The wait of the start for the catalog that holds its workspace.
pub(crate) struct WorkspaceRestore {
    target: RestoreTarget,
    /// The route of the link of the start.
    route: Option<CloudLinkRoute>,
    nav_gen: u64,
    /// The active workspace and route of the start, once the mount finished. A change is a
    /// navigation of the user.
    start: Option<(String, DesktopRoute)>,
    opening: bool,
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
            nav_gen: self.cloud.nav_gen,
            start: None,
            opening: false,
        });
        // The mount opens the stored tabs of the local workspaces after the host attached the
        // cloud. The start route is the one that the user sees once the mount finished.
        let shell = cx.weak_entity();
        cx.defer(move |cx| {
            let _ = shell.update(cx, |this, _| {
                let start = (
                    this.state.store.active_workspace().id.clone(),
                    this.state.split.active().active_route().clone(),
                );
                if let Some(restore) = &mut this.cloud.restore {
                    restore.start.get_or_insert(start);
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
        let Some(nav_gen) = self.cloud.restore.as_ref().map(|restore| restore.nav_gen) else {
            return false;
        };
        if !self.restore_is_current(nav_gen) {
            self.cloud.restore = None;
            return false;
        }
        true
    }

    /// A navigation of the user: the start no longer opens its workspace.
    pub(super) fn note_user_navigation(&mut self) {
        self.cloud.nav_gen = self.cloud.nav_gen.wrapping_add(1);
        self.cloud.restore = None;
    }

    /// A sign-in of `scope` drops a wait for the workspace of another account.
    pub(super) fn note_sign_in(&mut self, scope: &AccountScope) {
        let other = self.cloud.restore.as_ref().is_some_and(
            |restore| matches!(&restore.target, RestoreTarget::Last(last) if last.scope != *scope),
        );
        if other {
            self.note_user_navigation();
        }
    }

    fn restore_is_current(&self, nav_gen: u64) -> bool {
        self.cloud.restore.as_ref().is_some_and(|restore| {
            restore.nav_gen == nav_gen
                && self.cloud.nav_gen == nav_gen
                && restore.start.as_ref().is_none_or(|(workspace, route)| {
                    self.state.store.active_workspace().id == *workspace
                        && self.state.split.active().active_route() == route
                })
        })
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
        if restore.opening || self.cloud_runtime.is_none() || self.cloud.busy {
            return;
        }
        let nav_gen = restore.nav_gen;
        if !self.restore_is_current(nav_gen) {
            self.cloud.restore = None;
            return;
        }
        let cloud = &self.cloud;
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
        };
        let Some((scope, workspace)) = found else {
            return;
        };
        if let Some(restore) = &mut self.cloud.restore {
            restore.opening = true;
        }
        self.open_cloud_workspace(scope, workspace.id, workspace.name, Some(nav_gen), cx);
    }

    /// The answer of an open for the start: whether the user stayed where the start left them.
    /// The wait stays until the mount took the workspace, so the mount keeps the link of the
    /// page.
    pub(super) fn finish_workspace_restore(&mut self, nav_gen: u64) -> bool {
        let current = self.restore_is_current(nav_gen);
        if !current {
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
            let active = self.state.store.active_workspace().id.clone();
            let shown = self.state.split.active().active_route().clone();
            self.cloud.pending_link_route = Some((active, shown, route));
        }
    }

    /// Open the route of the link that waits for the replica, while the user stays on the route
    /// of the mount. Returns `true` when it opened the route.
    pub(super) fn retry_cloud_link_route(&mut self) -> bool {
        let Some((workspace, shown, mut route)) = self.cloud.pending_link_route.take() else {
            return false;
        };
        if self.state.store.active_workspace().id != workspace
            || *self.state.split.active().active_route() != shown
        {
            return false;
        }
        if self.apply_cloud_link_route(&mut route) {
            return true;
        }
        self.cloud.pending_link_route = Some((workspace, shown, route));
        false
    }

    fn apply_cloud_link_route(&mut self, route: &mut CloudLinkRoute) -> bool {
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
