use affine_client::{AccountAccess, remote::ServerDeployment};
use ui::{Div, InteractiveElement, ParentElement, Styled, div, px};

use crate::{DesktopPalette, DesktopShellView, WorkspaceKind, i18n::Locale};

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
        let deployment = shell
            .cloud
            .servers
            .iter()
            .find(|server| server.base_url == scope.origin.as_str())
            .map(|server| server.is_self_hosted)
            .or_else(|| capabilities.map(|caps| caps.is_selfhosted))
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
    let locale = Locale::parse(&state.display_language);
    let [joined_label, local_label, team_label, self_hosted] = workspace_label_copy(locale);
    let labels = [
        (joined, "--affine-v2-chip-label-yellow", joined_label),
        (is_local, "--affine-v2-chip-label-orange", local_label),
        (
            deployment == Some(false),
            "--affine-v2-chip-label-blue",
            crate::i18n::sync_affine_cloud(locale),
        ),
        (team, "--affine-v2-chip-label-purple", team_label),
        (
            deployment == Some(true),
            "--affine-v2-chip-label-purple",
            self_hosted,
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
                    Some(MODAL_ID),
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

fn workspace_label_copy(locale: crate::i18n::Locale) -> [&'static str; 4] {
    use crate::i18n::Locale;

    match locale {
        Locale::En => [
            "Joined Workspace",
            "Local",
            "Team Workspace",
            "Self-Hosted Server",
        ],
        Locale::ZhHans => ["加入的工作区", "本地", "团队空间", "自托管服务器"],
        Locale::ZhHant => ["加入的工作區", "本機", "團隊工作區", "自托管伺服器"],
        Locale::Ja => [
            "ワークスペースに参加",
            "ローカル",
            "チームワークスペース",
            "セルフホスト型サーバー",
        ],
        Locale::Ko => [
            "가입한 워크스페이스",
            "로컬",
            "팀 워크스페이스",
            "Self-Hosted 서버",
        ],
        Locale::De => [
            "Workspace beigetreten",
            "Lokal",
            "Team-Workspace",
            "Selbst gehosteter Server",
        ],
        Locale::Fr => [
            "Espace de travail rejoint",
            "Local",
            "Espace de travail d'équipe",
            "Serveur auto-hébergé",
        ],
        Locale::Es => [
            "Espacio de Trabajo Unido",
            "Local",
            "Espacio de trabajo de equipo",
            "Servidor autohospedado",
        ],
        Locale::PtBr => [
            "Workspace associado",
            "Local",
            "Workspace de Equipe",
            "Servidor Auto-hospedado",
        ],
        Locale::Ru => [
            "Присоединённое рабочее пространство",
            "Локально",
            "Командное рабочее пространство",
            "Self-Hosted сервер",
        ],
        Locale::Pl => [
            "Dołączona przestrzeń robocza",
            "Lokalnie",
            "Przestrzeń Robocza Zespołu",
            "Serwer lokalny",
        ],
        Locale::Uk => [
            "Приєднаний робочий простір",
            "Локальний",
            "Робочий простір команди",
            "Сервер з власною хостингом",
        ],
        Locale::It => [
            "Spazio di lavoro unito",
            "Locale",
            "Spazio di Lavoro di Squadra",
            "Server autogestito",
        ],
        Locale::Ca => [
            "Espai de Treball Unit",
            "Local",
            "Espai de treball d'equip",
            "Servidor autoallotjat",
        ],
        Locale::Da => [
            "Joined Workspace",
            "Local",
            "Team Workspace",
            "Self-Hosted Server",
        ],
        Locale::NbNo => [
            "Joined Workspace",
            "Lokal",
            "Team Workspace",
            "Self-Hosted Server",
        ],
        Locale::SvSe => [
            "Gått med i arbetsyta",
            "Lokal",
            "Teamarbetsyta",
            "Självhostad server",
        ],
        Locale::Ar => [
            "مساحة العمل المشتركة",
            "محلي",
            "مساحة العمل الفريقية",
            "خادم مستضاف ذاتيًا",
        ],
        Locale::Fa => [
            "فضای کاری پیوسته",
            "محلی",
            "فضای کاری تیم",
            "سرور خود میزبانی شده",
        ],
        Locale::Tr => [
            "Katılan Çalışma Alanı",
            "Yerel",
            "Ekip Çalışma Alanı",
            "Kendi Kendine Barındırılan Sunucu",
        ],
        Locale::Hi => [
            "Joined Workspace",
            "Local",
            "Team Workspace",
            "Self-Hosted Server",
        ],
        Locale::Kk => [
            "Қосылған жұмыс кеңістігі",
            "Жергілікті",
            "Командалық жұмыс кеңістігі",
            "Self-Hosted сервер",
        ],
        Locale::Ur => [
            "ورک اسپیس میں شمولیت اختیار کی۔",
            "مقامی",
            "ٹیم ورک اسپیس",
            "سیلف ہوسٹڈ سرور",
        ],
    }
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
                // Drop the registry after opening Preference so the next frame uses the
                // deployment in the active workspace's member response.
                session.shell(|view, _, cx| {
                    assert!(view.collab.members.capabilities().unwrap().is_selfhosted);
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
