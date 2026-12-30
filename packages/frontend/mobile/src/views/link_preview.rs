//! Host-wired link preview reload for embedded mobile editors.

use std::rc::Rc;

use affine_client::remote::LinkPreviewPort;
use affine_store::CanonicalOrigin;
use playground::{LinkPreviewCompletion, LinkPreviewHandler, LinkPreviewResult, PlaygroundView};
use ui::{Context, WeakEntity};

use super::MobileShellView;

/// Makes an uncredentialed link preview port for bookmark and external embed reloads.
pub type LinkPreviewPorts = Rc<dyn Fn() -> Box<dyn LinkPreviewPort>>;

pub(crate) fn resolve_link_preview_origin_for_state(
    state: &crate::state::MobileAppState,
) -> Option<CanonicalOrigin> {
    let active = state.active_workspace();
    if active.summary.is_cloud
        && let Ok(origin) = CanonicalOrigin::parse(&active.scope.server_endpoint)
    {
        return Some(origin);
    }
    CanonicalOrigin::parse(state.cloud.official_cloud_url()).ok()
}

impl MobileShellView {
    /// Attach the host's uncredentialed link preview port maker.
    pub fn set_link_preview_ports(&mut self, ports: LinkPreviewPorts) {
        self.link_preview_ports = Some(ports);
    }

    pub(crate) fn resolve_link_preview_origin(&self) -> Option<CanonicalOrigin> {
        resolve_link_preview_origin_for_state(&self.state)
    }

    pub(crate) fn request_link_preview(
        &mut self,
        url: String,
        completion: LinkPreviewCompletion,
        cx: &mut Context<Self>,
    ) {
        let Some(ports) = self.link_preview_ports.clone() else {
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

pub(super) fn bind_editor_link_preview_handler(
    view: &mut PlaygroundView,
    shell: &WeakEntity<MobileShellView>,
) {
    let shell = shell.clone();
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
            done(Err("Mobile shell unavailable".to_owned()), app);
        }
    });
    view.set_link_preview_handler(Some(handler));
}

#[cfg(test)]
mod tests {
    use affine_store::{AccountScope, CanonicalOrigin};
    use ui_tokens::ThemeMode;

    use super::resolve_link_preview_origin_for_state;
    use crate::{Locale, seed_showcase_state};

    #[test]
    fn local_workspace_ignores_signed_in_self_hosted_account_origin() {
        let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-12-30");
        assert!(!state.active_workspace().summary.is_cloud);
        let self_hosted = CanonicalOrigin::parse("https://selfhost.example.com").unwrap();
        state.cloud.active_account = Some(AccountScope {
            origin: self_hosted.clone(),
            user_id: "u-1".into(),
        });

        let resolved = resolve_link_preview_origin_for_state(&state).expect("official origin");
        assert_ne!(resolved, self_hosted);
        assert_eq!(resolved.as_str(), state.cloud.official_cloud_url());
    }
}
