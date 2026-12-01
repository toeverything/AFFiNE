use std::collections::BTreeMap;

use affine_client::{WorkspaceSyncProgress, auth::AccountAccess};
use affine_store::AccountScope;

use super::DesktopCloudState;

pub(super) type WorkspaceProgress =
    BTreeMap<AccountScope, BTreeMap<String, (Option<u64>, WorkspaceSyncProgress)>>;

impl DesktopCloudState {
    pub(crate) fn workspace_sync_progress(
        &self,
        scope: &AccountScope,
        id: &str,
    ) -> Option<WorkspaceSyncProgress> {
        match self.workspace_access(scope, id) {
            AccountAccess::ReauthRequired => return Some(WorkspaceSyncProgress::AuthRequired),
            AccountAccess::VaultLocked => return Some(WorkspaceSyncProgress::Offline),
            AccountAccess::Sealed => return Some(WorkspaceSyncProgress::PermissionRevoked),
            AccountAccess::SignedOut => return None,
            AccountAccess::Active => {}
        }
        let (epoch, progress) = self.sync_progress.get(scope)?.get(id)?;
        (*epoch == self.session_epochs.get(scope).copied()).then_some(*progress)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use WorkspaceSyncProgress::{AuthRequired, Synced, Syncing};

    #[test]
    fn workspace_sync_progress_rejects_a_stale_sign_in_and_another_accounts_snapshot() {
        let first = AccountScope {
            origin: "https://notes.example.com".parse().unwrap(),
            user_id: "first".into(),
        };
        let second = AccountScope {
            origin: first.origin.clone(),
            user_id: "second".into(),
        };
        let id = "shared";
        let syncing = Syncing {
            settled: 3,
            total: 7,
        };
        let mut cloud = DesktopCloudState::default();
        cloud.access.insert(first.clone(), AccountAccess::Active);
        cloud.access.insert(second.clone(), AccountAccess::Active);
        cloud.session_epochs.insert(first.clone(), 7);
        cloud.session_epochs.insert(second.clone(), 8);
        cloud.sync_progress.insert(
            first.clone(),
            BTreeMap::from([(id.into(), (Some(7), Synced))]),
        );
        cloud.sync_progress.insert(
            second.clone(),
            BTreeMap::from([(id.into(), (Some(8), syncing))]),
        );
        assert_eq!(cloud.workspace_sync_progress(&first, id), Some(Synced));
        assert_eq!(cloud.workspace_sync_progress(&second, id), Some(syncing));
        cloud.session_epochs.insert(first.clone(), 9);
        assert_eq!(cloud.workspace_sync_progress(&first, id), None);
        assert_eq!(cloud.workspace_sync_progress(&second, id), Some(syncing));
        cloud
            .access
            .insert(second.clone(), AccountAccess::ReauthRequired);
        assert_eq!(
            cloud.workspace_sync_progress(&second, id),
            Some(AuthRequired)
        );
    }

    #[test]
    fn workspace_sync_progress_checks_the_sealed_workspace_before_its_snapshot() {
        let scope = AccountScope {
            origin: "https://notes.example.com".parse().unwrap(),
            user_id: "reader".into(),
        };
        let mut cloud = DesktopCloudState::default();
        cloud.access.insert(scope.clone(), AccountAccess::Active);
        cloud.session_epochs.insert(scope.clone(), 7);
        cloud.sync_progress.insert(
            scope.clone(),
            BTreeMap::from([
                ("sealed".into(), (Some(7), Synced)),
                ("active".into(), (Some(7), Synced)),
            ]),
        );
        assert_eq!(
            cloud.workspace_sync_progress(&scope, "sealed"),
            Some(Synced)
        );
        cloud
            .workspace_access
            .insert((scope.clone(), "sealed".into()), AccountAccess::Sealed);
        assert_eq!(
            cloud.workspace_sync_progress(&scope, "active"),
            Some(Synced)
        );
        assert_eq!(
            cloud.workspace_sync_progress(&scope, "sealed"),
            Some(WorkspaceSyncProgress::PermissionRevoked)
        );
    }

    #[test]
    fn workspace_sync_progress_tooltips_follow_rows_when_the_list_reorders() {
        use std::time::Duration;

        use affine_client::remote::RemoteWorkspace;
        use ui::{Modifiers, MouseMoveEvent, PlatformInput, point, px};
        use ui_tokens::ThemeMode;

        use crate::{DesktopAppState, editor_host::tests::open_test_shell};

        const TOOLTIP: &str = "desktop.sidebar.workspace_sync_tooltip";
        let scope = AccountScope {
            origin: "https://notes.example.com".parse().unwrap(),
            user_id: "reader".into(),
        };
        let state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-09");
        let (platform, app, handle, window) = open_test_shell(state, 1280, 800);
        app.update(|cx| {
            handle
                .update(cx, |view, _, cx| {
                    let cloud = &mut view.cloud;
                    cloud.access.insert(scope.clone(), AccountAccess::Active);
                    cloud.session_epochs.insert(scope.clone(), 7);
                    cloud.accounts.entry(scope.clone()).or_default().workspaces =
                        ["first", "second"]
                            .into_iter()
                            .map(|id| RemoteWorkspace {
                                id: id.into(),
                                name: id.into(),
                                read_only: false,
                            })
                            .collect();
                    cloud.sync_progress.insert(
                        scope.clone(),
                        BTreeMap::from([
                            (
                                "first".into(),
                                (
                                    Some(7),
                                    Syncing {
                                        settled: 1,
                                        total: 2,
                                    },
                                ),
                            ),
                            ("second".into(), (Some(7), Synced)),
                        ]),
                    );
                    view.state.sidebar.workspace_menu_open = true;
                    cx.notify();
                })
                .unwrap();
        });
        let frame = || {
            window.request_frame();
            platform.run_until_parked();
            app.update(|cx| {
                handle
                    .update(cx, |_, win, _| win.frame_snapshot().clone())
                    .unwrap()
            })
        };
        let move_pointer = |position| {
            window.dispatch_input(PlatformInput::MouseMove(MouseMoveEvent {
                position,
                pressed_button: None,
                modifiers: Modifiers::default(),
            }));
            platform.run_until_parked();
            platform.advance_clock(Duration::from_millis(550));
        };
        let row = |id: &str| {
            let key = ui::hash(&(&scope, &id.to_owned()));
            format!("desktop.sidebar.cloud_workspace.{key}")
        };
        let tooltip = |id: &str| {
            move_pointer(point(px(700.0), px(550.0)));
            let before = frame();
            assert!(!before.elements.contains_key(TOOLTIP));
            let bounds = before.elements[&row(id)].bounds;
            move_pointer(point(
                px(bounds.x + 70.0),
                px(bounds.y + bounds.height / 2.0),
            ));
            frame().elements[TOOLTIP].text.clone()
        };
        let initial = frame();
        assert!(
            initial.elements[&row("first")].bounds.y < initial.elements[&row("second")].bounds.y
        );
        assert_eq!(
            tooltip("first").as_deref(),
            Some("Syncing with AFFiNE Cloud (50%)")
        );
        assert_eq!(
            tooltip("second").as_deref(),
            Some("Documents from AFFiNE Cloud are synced to this device.")
        );

        app.update(|cx| {
            handle
                .update(cx, |view, _, cx| {
                    view.cloud
                        .accounts
                        .get_mut(&scope)
                        .unwrap()
                        .workspaces
                        .reverse();
                    cx.notify();
                })
                .unwrap();
        });
        let reordered = frame();
        assert!(
            reordered.elements[&row("second")].bounds.y
                < reordered.elements[&row("first")].bounds.y
        );
        assert_eq!(
            tooltip("second").as_deref(),
            Some("Documents from AFFiNE Cloud are synced to this device.")
        );
        assert_eq!(
            tooltip("first").as_deref(),
            Some("Syncing with AFFiNE Cloud (50%)")
        );
    }
}
