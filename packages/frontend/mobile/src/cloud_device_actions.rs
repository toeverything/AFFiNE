//! Active device session revocation actions for the `Account` sheet.

use affine_client::ClientError;
use affine_store::AccountScope;

use crate::{
    cloud_actions::HostCheckout,
    state::{format_client_error, is_current_device_session},
    views::MobileShellView,
};

impl MobileShellView {
    pub(crate) fn perform_device_a11y_action(
        &mut self,
        node_id: &str,
        _now_ms: f64,
        cx: &mut ui::Context<Self>,
    ) -> bool {
        if self.state.cloud.cloud_request_in_flight {
            return false;
        }
        match node_id {
            "mobile.sheet.account.device_revoke_cancel" => {
                self.state.cloud.pending_device_revoke.take().is_some()
            }
            "mobile.sheet.account.device_revoke_confirm" => self.confirm_device_revoke_action(cx),
            _ => {
                let Some(idx_str) = node_id.strip_prefix("mobile.sheet.account.device_sign_out.")
                else {
                    return false;
                };
                let Ok(idx) = idx_str.parse::<usize>() else {
                    return false;
                };
                self.trigger_device_sign_out_by_index(idx, cx)
            }
        }
    }

    pub(crate) fn trigger_device_sign_out_by_index(
        &mut self,
        idx: usize,
        _cx: &mut ui::Context<Self>,
    ) -> bool {
        if self.state.cloud.cloud_request_in_flight {
            return false;
        }
        let fallback = self.state.locale().strings().device_fallback_name;
        self.state.cloud.trigger_device_sign_out_row(idx, fallback)
    }

    pub(crate) fn confirm_device_revoke_action(&mut self, cx: &mut ui::Context<Self>) -> bool {
        if self.state.cloud.cloud_request_in_flight {
            return false;
        }
        let Some(pending) = self.state.cloud.pending_device_revoke.take() else {
            return false;
        };
        let Some(info) = self.state.cloud.active_account_info().cloned() else {
            return false;
        };
        if pending.scope != info.scope {
            return false;
        }
        let Some(sess) = self
            .state
            .cloud
            .active_sessions
            .get(&info.scope)
            .and_then(|list| list.iter().find(|s| s.id == pending.session_id))
        else {
            return false;
        };
        if is_current_device_session(sess, self.state.cloud.auth.session_id(&info.scope)) {
            let pending_count = self.state.pending_updates_for_scope(&info.scope);
            self.request_sign_out_action(&info.scope, pending_count, cx);
            return true;
        }
        if !self.state.cloud.device_revoke_supported || self.cloud_host.is_none() {
            return false;
        }
        self.execute_device_revoke(info.scope, pending.session_id, cx);
        true
    }

    fn execute_device_revoke(
        &mut self,
        scope: AccountScope,
        session_id: String,
        cx: &mut ui::Context<Self>,
    ) {
        let Some(shared) = self.cloud_host.clone() else {
            return;
        };
        let locale = self.state.locale();
        let Some(req_gen) = self.state.cloud.begin_cloud_request() else {
            return;
        };
        let Some(mut checkout) = HostCheckout::take(&shared) else {
            self.state.cloud.finish_cloud_request(req_gen);
            return;
        };
        cx.spawn(async move |view, cx| {
            let mut err_msg = None;
            let mut revoked = false;
            match checkout.as_mut() {
                None => err_msg = Some("Server port is not connected.".to_string()),
                Some(host) => match host.revoke_account_session(&scope, &session_id).await {
                    Ok(()) => revoked = true,
                    Err(err) => {
                        err_msg = Some(format_client_error(&ClientError::Remote(err), locale));
                    }
                },
            }
            let refreshed = match (revoked, checkout.as_mut()) {
                (true, Some(host)) => host.account_sessions(&scope).await.ok(),
                _ => None,
            };
            drop(checkout);
            let _ = view.update(cx, |shell, cx| {
                shell.state.cloud.finish_device_revoke_result(
                    &scope,
                    &session_id,
                    req_gen,
                    revoked,
                    refreshed,
                    err_msg,
                );
                cx.notify();
            });
        })
        .detach();
    }
}
