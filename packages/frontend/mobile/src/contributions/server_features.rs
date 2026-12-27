use affine_client::{AccountAccess, server::ServerFeatures};
use affine_store::AccountScope;
use ui::{App, AppContext as _, AsyncApp, Entity};

use super::WindowContributions;
use crate::{MobileShellView, state::workspace_account_scope};

pub(super) struct WorkspaceAccount {
    endpoint: String,
    user: String,
    scope: Option<AccountScope>,
}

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

impl WindowContributions<'_> {
    /// The read-only server features of this shell.
    pub fn server_features(&self) -> ShellServerFeatures {
        let slots = &self.shell.contributions;
        if !slots.server_features_used.replace(true) {
            let shell = slots.shell.clone();
            slots
                .server_features
                .1
                .spawn(async move |cx| {
                    let _ = shell.update(cx, |shell, cx| {
                        if let Some(scope) = shell.state.cloud.active_account.clone() {
                            shell.ensure_account_server_features(scope, cx);
                        }
                    });
                })
                .detach();
        }
        slots.server_features.clone()
    }
}

impl MobileShellView {
    pub(crate) fn server_features_used(&self) -> bool {
        self.contributions.server_features_used.get()
    }

    pub(super) fn sync_server_features(&self, cx: &mut App) {
        let slots = &self.contributions;
        if !slots.server_features_used.get() {
            return;
        }
        let cloud = &self.state.cloud;
        let workspace = self.state.active_workspace();
        let mut cached = slots.feature_workspace.borrow_mut();
        if !workspace.summary.is_cloud {
            *cached = None;
        } else if cached.as_ref().is_none_or(|account| {
            account.endpoint != workspace.scope.server_endpoint
                || account.user != workspace.scope.account_id
        }) {
            *cached = Some(WorkspaceAccount {
                endpoint: workspace.scope.server_endpoint.clone(),
                user: workspace.scope.account_id.clone(),
                scope: workspace_account_scope(workspace),
            });
        }
        let usable = |scope: &&AccountScope| {
            !matches!(
                cloud.effective_access(scope),
                AccountAccess::Sealed | AccountAccess::SignedOut
            )
        };
        let scope = cached
            .as_ref()
            .and_then(|account| account.scope.as_ref())
            .filter(usable)
            .or_else(|| cloud.active_account.as_ref().filter(usable));
        let features = &slots.server_features.0;
        if let Some(next) = features.read(cx).updated(scope, cloud.registry.list()) {
            features.update(cx, |current, cx| {
                *current = next;
                cx.notify();
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{
        cell::{Cell, RefCell},
        rc::Rc,
    };

    use affine_client::DEFAULT_CLOUD_SERVER_ID;
    use ui::{Context, IntoElement, Render, Styled as _, Window, px};

    use super::*;
    use crate::contributions::{ContributedPresentation, ContributedSheet, tests::MobileTestHost};

    struct FeatureSheet {
        features: ShellServerFeatures,
        scope: AccountScope,
        reads: Rc<RefCell<Vec<Option<bool>>>>,
    }

    impl Render for FeatureSheet {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            self.reads
                .borrow_mut()
                .push(self.features.has_feature(&self.scope, "Sync", cx));
            ui::div().h(px(60.0))
        }
    }

    #[test]
    fn server_features_refresh_a_mounted_sheet_when_the_set_changes() {
        let host = MobileTestHost::open(None, None);
        let reads = Rc::new(RefCell::new(Vec::new()));
        let builds = Rc::new(Cell::new(0));
        let sheets = host.update(|shell, _, _| {
            let origin = shell
                .state
                .cloud
                .selected_server_entry()
                .unwrap()
                .base_url
                .parse()
                .unwrap();
            let scope = AccountScope {
                origin,
                user_id: "lin".into(),
            };
            shell
                .state
                .apply_signed_in_account(scope.clone(), "", "", None, 0.0, false);
            shell.state.cloud.active_account = Some(scope.clone());
            let mut slots = WindowContributions { shell };
            let features = slots.server_features();
            let (reads, builds) = (reads.clone(), builds.clone());
            slots.register_bottom_sheet(ContributedSheet {
                id: "contrib.features",
                title: "Features",
                title_in: None,
                takes_text: false,
                presentation: ContributedPresentation::default(),
                visible: None,
                build: Rc::new(move |_, _, cx| {
                    builds.set(builds.get() + 1);
                    cx.new(|_| FeatureSheet {
                        features: features.clone(),
                        scope: scope.clone(),
                        reads: reads.clone(),
                    })
                    .into()
                }),
            });
            slots.sheets()
        });
        assert!(
            host.app
                .update(|cx| sheets.open_bottom_sheet("contrib.features", cx))
        );
        host.pump();
        assert_eq!(reads.borrow().last(), Some(&None));
        for (names, expected) in [(["Sync"].as_slice(), true), (["Indexer"].as_slice(), false)] {
            host.update(|shell, _, cx| {
                shell
                    .state
                    .cloud
                    .registry
                    .update_server_config(
                        DEFAULT_CLOUD_SERVER_ID,
                        serde_json::json!({"features": names}),
                    )
                    .unwrap();
                cx.notify();
            });
            host.pump();
            assert_eq!(reads.borrow().last(), Some(&Some(expected)));
            assert_eq!(builds.get(), 1);
        }
    }
}
