//! Host-wired link preview reload for embedded desktop editors.

use std::rc::Rc;

use affine_client::remote::LinkPreviewPort;
use affine_store::CanonicalOrigin;
use playground::{LinkPreviewHandler, LinkPreviewResult, PlaygroundView};
use ui::{Context, WeakEntity};

use crate::{DesktopShellView, cloud::DesktopReleaseChannel};

impl DesktopShellView {
    /// Resolve the server origin used for `/api/worker/link-preview`.
    ///
    /// Cloud workspaces use their own server origin, matching JS `0.27.5`
    /// `LinkPreviewerService` (`ServerService.server.baseUrl`). Pure local workspaces never
    /// borrow another signed-in self-hosted account's origin: Web uses its own page origin,
    /// and Native falls back to the official cloud endpoint.
    pub(crate) fn resolve_link_preview_origin(&self) -> Option<CanonicalOrigin> {
        if let Some((scope, ..)) = self.active_cloud_workspace() {
            return Some(scope.origin);
        }
        let active_ws_id = &self.state.store.active_workspace().id;
        if let Some(origin) = self
            .editor_host
            .workspace_origins
            .get(active_ws_id)
            .and_then(|raw| CanonicalOrigin::parse(raw).ok())
        {
            return Some(origin);
        }
        #[cfg(target_arch = "wasm32")]
        {
            let _ = DesktopReleaseChannel::build();
            self.cloud
                .servers
                .first()
                .and_then(|server| CanonicalOrigin::parse(&server.base_url).ok())
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            CanonicalOrigin::parse(DesktopReleaseChannel::build().native_endpoint()).ok()
        }
    }

    pub(crate) fn request_link_preview(
        &mut self,
        url: String,
        completion: playground::LinkPreviewCompletion,
        cx: &mut Context<Self>,
    ) {
        let Some(ports) = self.collab_runtime.link_preview_ports.clone() else {
            completion(Err("Link preview unavailable".to_owned()), cx);
            return;
        };
        let Some(origin) = self.resolve_link_preview_origin() else {
            completion(Err("No server origin for link preview".to_owned()), cx);
            return;
        };
        let mut port: Box<dyn LinkPreviewPort> = ports();
        cx.spawn(async move |_, cx| {
            let result =
                port.fetch_link_preview(&origin, &url)
                    .await
                    .map(|preview| LinkPreviewResult {
                        title: preview.title,
                        description: preview.description,
                        icon: preview.icon,
                        image: preview.image,
                    });
            let _ = cx.update(move |app| {
                completion(result.map_err(|err| err.to_string()), app);
            });
        })
        .detach();
    }
}

/// Bind `PlaygroundView`'s `Reload` link preview handler to `DesktopShellView`.
pub(crate) fn bind_editor_link_preview_handler(
    view: &mut PlaygroundView,
    shell: WeakEntity<DesktopShellView>,
) {
    let handler: LinkPreviewHandler = Rc::new(move |url, completion, app| {
        let mut completion = Some(completion);
        let updated = shell.update(app, |shell, cx| {
            if let Some(done) = completion.take() {
                shell.request_link_preview(url, done, cx);
            }
        });
        if updated.is_err()
            && let Some(done) = completion.take()
        {
            done(Err("Editor shell unavailable".to_owned()), app);
        }
    });
    view.set_link_preview_handler(Some(handler));
}

#[cfg(test)]
mod tests {
    use affine_client::auth::AccountAccess;
    use affine_store::{AccountScope, CanonicalOrigin};
    use ui_tokens::ThemeMode;

    use crate::{
        DesktopAppState,
        cloud::{DesktopCloudAccount, DesktopReleaseChannel},
        editor_host::tests::open_test_shell,
    };

    #[test]
    fn local_workspace_ignores_signed_in_self_hosted_account_origin() {
        let state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-30");
        let (_platform, app, win, _hw) = open_test_shell(state, 1280, 800);
        let self_hosted = CanonicalOrigin::parse("https://selfhost.example.com").unwrap();
        let scope = AccountScope {
            origin: self_hosted.clone(),
            user_id: "u-1".into(),
        };
        app.update(|cx| {
            win.update(cx, |shell, _, _| {
                shell
                    .cloud
                    .access
                    .insert(scope.clone(), AccountAccess::Active);
                shell.cloud.accounts.insert(
                    scope.clone(),
                    DesktopCloudAccount {
                        profile: None,
                        workspaces: Vec::new(),
                    },
                );
                let resolved = shell
                    .resolve_link_preview_origin()
                    .expect("official origin");
                assert_ne!(resolved, self_hosted);
                assert_eq!(
                    resolved.as_str(),
                    DesktopReleaseChannel::build().native_endpoint()
                );
            })
        })
        .unwrap();
    }
}
