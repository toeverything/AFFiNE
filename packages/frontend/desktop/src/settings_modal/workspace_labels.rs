use affine_client::{AccountAccess, remote::ServerDeployment};
use affine_i18n::Key;
use ui::{Div, InteractiveElement, ParentElement, Styled, div, px};

use crate::{DesktopPalette, DesktopShellView, WorkspaceKind};

use super::MODAL_ID;

pub(super) fn render(shell: &DesktopShellView, palette: DesktopPalette) -> Option<Div> {
    let state = shell.state();
    let is_local = state.store.active_workspace().kind == WorkspaceKind::Local;
    let cloud = shell.active_cloud_workspace().map(|(scope, remote, _, _)| {
        let members = &shell.collab.members;
        let capabilities = if shell.cloud.access(&scope) == AccountAccess::Active
            && members.workspace.as_ref() == Some(&(scope.clone(), remote))
        {
            members.capabilities()
        } else {
            None
        };
        let deployment = capabilities
            .map(|caps| caps.is_selfhosted)
            .or_else(|| {
                shell
                    .cloud
                    .servers
                    .iter()
                    .find(|server| server.base_url == scope.origin.as_str())
                    .map(|server| server.is_self_hosted)
            })
            .or_else(|| {
                shell
                    .cloud
                    .server_capabilities(&scope.origin)
                    .map(|caps| caps.deployment == ServerDeployment::Selfhosted)
            });
        (
            capabilities.is_some_and(|caps| !caps.is_owner),
            capabilities.is_some_and(|caps| caps.is_team),
            deployment,
        )
    });
    let (joined, team, deployment) = cloud.unwrap_or_default();
    let locale = state.locale();
    let labels = [
        (
            joined,
            "--affine-v2-chip-label-yellow",
            Key::ShellSurfaceJoinedWorkspace.t(locale),
        ),
        (
            is_local,
            "--affine-v2-chip-label-orange",
            Key::ShellSurfaceLocalWorkspace.t(locale),
        ),
        (
            deployment == Some(false),
            "--affine-v2-chip-label-blue",
            Key::CollabLocalShareSyncAffineCloud.t(locale),
        ),
        (
            team,
            "--affine-v2-chip-label-purple",
            Key::ShellSurfaceTeamWorkspace.t(locale),
        ),
        (
            deployment == Some(true),
            "--affine-v2-chip-label-purple",
            Key::ShellSurfaceSelfHostedServer.t(locale),
        ),
    ];
    let tokens = crate::theme_tokens_for(state.theme);
    let border = crate::theme_color(tokens, "--affine-white-30", tokens.background_primary);
    let chips: Vec<_> = labels
        .into_iter()
        .enumerate()
        .filter(|(_, (show, _, _))| *show)
        .map(|(index, (_, token, label))| {
            div()
                .snapshot(
                    ui::snap_id!("desktop.settings.preference.label.{index}"),
                    Some(ui::snap_id!("{MODAL_ID}")),
                )
                .snapshot_text(label)
                .flex()
                .items_center()
                .justify_center()
                .px(px(10.0))
                .py(px(2.0))
                .rounded(px(6.0))
                .border_1()
                .border_color(border)
                .bg(crate::theme_color(tokens, token, tokens.background_primary))
                .text_size(px(12.0))
                .line_height(px(20.0))
                .text_color(palette.text_primary)
                .whitespace_nowrap()
                .child(label)
        })
        .collect();
    (!chips.is_empty()).then(|| {
        div()
            .w_full()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(10.0))
            .mt(px(12.0))
            .children(chips)
    })
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, rc::Rc};

    use ui_tokens::ThemeMode;

    use crate::settings_modal::{
        Page,
        settings_controls_tests::{MockState, attach_mock_cloud, test_scope},
        tests::Session,
    };

    #[test]
    fn preference_labels_follow_workspace_role_team_and_deployment() {
        #[derive(Clone, Copy, Debug)]
        struct Cloud {
            is_owner: bool,
            is_team: bool,
            is_selfhosted: bool,
        }
        let cases: [(Option<Cloud>, &[&str]); 4] = [
            (None, &["Local"]),
            (
                Some(Cloud {
                    is_owner: true,
                    is_team: false,
                    is_selfhosted: false,
                }),
                &["Sync with AFFiNE Cloud"],
            ),
            (
                Some(Cloud {
                    is_owner: false,
                    is_team: true,
                    is_selfhosted: false,
                }),
                &[
                    "Joined Workspace",
                    "Sync with AFFiNE Cloud",
                    "Team Workspace",
                ],
            ),
            (
                Some(Cloud {
                    is_owner: true,
                    is_team: true,
                    is_selfhosted: true,
                }),
                &["Team Workspace", "Self-Hosted Server"],
            ),
        ];
        for (cloud, expected) in cases {
            let session = Session::new(1280, 800, ThemeMode::Light);
            if let Some(Cloud {
                is_owner,
                is_team,
                is_selfhosted,
            }) = cloud
            {
                let shared = Rc::new(RefCell::new(MockState {
                    is_owner,
                    is_admin: false,
                    is_team,
                    is_selfhosted,
                    ..Default::default()
                }));
                attach_mock_cloud(&session, &shared);
                session.shell(|view, _, cx| {
                    view.select_cloud_workspace(
                        test_scope(),
                        "ws-cloud".into(),
                        "Cloud Team".into(),
                        cx,
                    );
                });
                session.run_until_parked();
                session.shell(|view, _, cx| view.load_workspace_members(true, cx));
                session.run_until_parked();
            }
            session.click(Page::Preference.id());
            session.run_until_parked();
            if cloud.is_some_and(|case| case.is_selfhosted) {
                // Loaded workspace capabilities win even before the server registry is cleared,
                // and continue to resolve after clearing the server registry.
                session.shell(|view, window, cx| {
                    assert!(view.collab.members.capabilities().unwrap().is_selfhosted);
                    let before_clear: Vec<_> = window
                        .frame_snapshot()
                        .elements
                        .iter()
                        .filter_map(|(id, el)| {
                            id.starts_with("desktop.settings.preference.label.")
                                .then(|| el.text.as_deref().unwrap())
                        })
                        .collect();
                    assert!(before_clear.contains(&"Self-Hosted Server"));
                    view.cloud.servers.clear();
                    cx.notify();
                });
                session.window.request_frame();
            }
            session.shell(|_, window, _| {
                let frame = window.frame_snapshot();
                let mut labels = frame
                    .elements
                    .iter()
                    .filter_map(|(id, element)| {
                        id.starts_with("desktop.settings.preference.label.")
                            .then_some(element)
                    })
                    .collect::<Vec<_>>();
                labels.sort_by(|left, right| left.bounds.x.total_cmp(&right.bounds.x));
                assert_eq!(
                    labels
                        .iter()
                        .map(|element| element.text.as_deref().unwrap())
                        .collect::<Vec<_>>(),
                    expected,
                    "{cloud:?}",
                );
                if matches!(
                    cloud,
                    Some(Cloud {
                        is_owner: false,
                        is_team: true,
                        is_selfhosted: false
                    })
                ) {
                    assert!(
                        !frame
                            .elements
                            .contains_key("desktop.settings.workspace_billing")
                    );
                }
            });
        }
    }
}
