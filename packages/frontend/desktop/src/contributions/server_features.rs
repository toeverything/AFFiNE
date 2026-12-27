use std::{cell::Cell, rc::Rc};

use affine_client::{AccountAccess, server::ServerFeatures};
use affine_store::AccountScope;
use ui::{App, AppContext as _, AsyncApp, Entity};

use crate::DesktopShellView;

/// The advertised features for the current account.
/// A change to this set refreshes views that read the handle during render.
#[derive(Clone)]
pub struct ShellServerFeatures(Entity<ServerFeatures>, AsyncApp);

impl ShellServerFeatures {
    pub(super) fn new(cx: &mut App) -> Self {
        Self(cx.new(|_| ServerFeatures::default()), cx.to_async())
    }

    /// Returns `None` for an unknown set or a different account.
    /// Returns `Some(false)` if a known set omits the feature.
    pub fn has_feature(&self, scope: &AccountScope, feature: &str, cx: &App) -> Option<bool> {
        self.0.read(cx).has_feature(scope, feature)
    }
}

impl super::WindowContributions<'_> {
    pub(super) fn ensure_server_features_requested(&self) {
        let slots = &self.shell.contributions;
        if !slots.server_features_used.replace(true) {
            let shell = slots.shell.clone();
            slots
                .server_features
                .1
                .spawn(async move |cx| {
                    let _ = shell.update(cx, |shell, cx| shell.request_server_features(cx));
                })
                .detach();
        }
    }

    /// The read-only server features of this shell.
    pub fn server_features(&self) -> ShellServerFeatures {
        self.ensure_server_features_requested();
        self.shell.contributions.server_features.clone()
    }
}

impl DesktopShellView {
    pub(crate) fn server_features_used(&self) -> Rc<Cell<bool>> {
        self.contributions.server_features_used.clone()
    }

    pub(super) fn sync_server_features(&self, cx: &mut App) {
        let slots = &self.contributions;
        if !slots.server_features_used.get() {
            return;
        }
        let usable = |scope: &&AccountScope| {
            !matches!(
                self.cloud.access(scope),
                AccountAccess::Sealed | AccountAccess::SignedOut
            )
        };
        let scope = self
            .active_workspace_scope_parts()
            .0
            .filter(usable)
            .or_else(|| self.cloud.active_scope.as_ref().filter(usable));
        let features = &slots.server_features.0;
        if let Some(next) = features.read(cx).updated(scope, &self.cloud.servers) {
            features.update(cx, |current, cx| {
                *current = next;
                cx.notify();
            });
        }
        if !slots.settings_sections.is_empty() {
            let active_account = self
                .cloud
                .active_scope
                .as_ref()
                .filter(|scope| self.cloud.access(scope) == AccountAccess::Active);
            let account_features = &slots.account_server_features.0;
            if let Some(next) = account_features
                .read(cx)
                .updated(active_account, &self.cloud.servers)
            {
                account_features.update(cx, |current, cx| {
                    *current = next;
                    cx.notify();
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{
        cell::{Cell, RefCell},
        rc::Rc,
    };

    use affine_client::{DEFAULT_CLOUD_SERVER_ID, PlatformKind, ServerRegistry};
    use ui::{Context, IntoElement, Render, Styled, Window};
    use ui_tokens::{ThemeMode, icons};

    use super::*;
    use crate::{
        DesktopAppState, DocInspectorTab, SidebarTab, SidebarTabPlacement,
        editor_host::tests::open_test_shell,
    };

    struct FeaturePanel {
        features: ShellServerFeatures,
        scope: AccountScope,
        reads: Rc<RefCell<Vec<Option<bool>>>>,
    }

    impl Render for FeaturePanel {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            self.reads
                .borrow_mut()
                .push(self.features.has_feature(&self.scope, "Sync", cx));
            ui::div().size_full()
        }
    }

    #[test]
    fn server_features_refresh_a_mounted_tab_on_probe_and_account_switch() {
        let state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
        let (platform, app, handle, window) = open_test_shell(state, 1280, 800);
        let scope = AccountScope {
            origin: "https://notes.example.com".parse().unwrap(),
            user_id: "lin".into(),
        };
        let mut registry = ServerRegistry::new(PlatformKind::Desktop, scope.origin.as_str());
        let reads = Rc::new(RefCell::new(Vec::new()));
        let builds = Rc::new(Cell::new(0));
        app.update(|cx| {
            handle
                .update(cx, |shell, _, cx| {
                    shell.cloud.active_scope = Some(scope.clone());
                    shell
                        .cloud
                        .access
                        .insert(scope.clone(), AccountAccess::Active);
                    shell.cloud.servers = registry.list().to_vec();
                    shell.configure_for_test(|slots| {
                        let features = slots.server_features();
                        let (scope, reads, builds) = (scope.clone(), reads.clone(), builds.clone());
                        slots.add_sidebar_tab(SidebarTab {
                            id: "contrib.features",
                            label: "Features",
                            label_in: None,
                            placement: SidebarTabPlacement::AfterBuiltIn,
                            icon: icons::INFORMATION,
                            visible: None,
                            build: Rc::new(move |_, cx| {
                                builds.set(builds.get() + 1);
                                cx.new(|_| FeaturePanel {
                                    features: features.clone(),
                                    scope: scope.clone(),
                                    reads: reads.clone(),
                                })
                                .into()
                            }),
                        });
                    });
                    shell.state.inspector_tab =
                        Some(DocInspectorTab::Contributed("contrib.features"));
                    cx.notify();
                })
                .unwrap();
        });
        let render = || {
            window.request_frame();
            platform.run_until_parked();
            window.request_frame();
            platform.run_until_parked();
            assert_eq!(builds.get(), 1);
            reads.borrow().last().copied().unwrap()
        };
        assert_eq!(render(), None);
        for (names, expected) in [(["Sync"].as_slice(), true), (["Indexer"].as_slice(), false)] {
            registry
                .update_server_config(
                    DEFAULT_CLOUD_SERVER_ID,
                    serde_json::json!({"features": names}),
                )
                .unwrap();
            app.update(|cx| {
                handle
                    .update(cx, |shell, _, cx| {
                        shell.cloud.servers = registry.list().to_vec();
                        cx.notify();
                    })
                    .unwrap();
            });
            assert_eq!(render(), Some(expected));
        }
        app.update(|cx| {
            handle
                .update(cx, |shell, _, cx| {
                    let other = AccountScope {
                        user_id: "ada".into(),
                        ..scope.clone()
                    };
                    shell
                        .cloud
                        .access
                        .insert(other.clone(), AccountAccess::Active);
                    shell.cloud.active_scope = Some(other);
                    cx.notify();
                })
                .unwrap();
        });
        assert_eq!(render(), None);
    }
}
