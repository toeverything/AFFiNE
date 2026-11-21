use affine_client::{
    admin::{
        AdminError, AdminFuture, AdminSetupPort, InitialAdmin, InitialAdminCreated,
        ServerSetupStatus,
    },
    remote::ensure_supported_server_version,
};
use affine_store::CanonicalOrigin;
use serde::Deserialize;
use serde_json::{Value, json};

use super::errors::admin_checked;
use crate::{
    api_client::ApiHttpMethod,
    http::{CompatV027Adapter, RawHttpTransport, decode_json, protocol, rest},
    probe_api::{SERVER_CONFIG, decode_server_deployment},
};

const CREATE_ADMIN_PATH: &str = "/api/setup/create-admin-user";

impl<T: RawHttpTransport> AdminSetupPort for CompatV027Adapter<T> {
    /// Read the setup status with the server probe query, so a server that predates the
    /// `version` field is `AdminError::UnsupportedServerVersion`.
    fn server_status<'a>(
        &'a mut self,
        origin: &'a CanonicalOrigin,
    ) -> AdminFuture<'a, ServerSetupStatus> {
        Box::pin(async move {
            let config = self
                .server_config(origin, "serverConfig", SERVER_CONFIG)
                .await?;
            let version = config["version"].as_str().unwrap_or_default().to_owned();
            ensure_supported_server_version(&version)?;
            let initialized = config["initialized"]
                .as_bool()
                .ok_or_else(|| protocol("Server config has no setup state"))?;
            Ok(ServerSetupStatus {
                deployment: config["type"]
                    .as_str()
                    .and_then(|kind| decode_server_deployment(kind).ok()),
                version,
                initialized,
            })
        })
    }

    /// The setup route sets a session cookie on success. The request carries no credentials,
    /// so that cookie signs nobody in.
    fn create_initial_admin<'a>(
        &'a mut self,
        origin: &'a CanonicalOrigin,
        admin: &'a InitialAdmin,
    ) -> AdminFuture<'a, InitialAdminCreated> {
        Box::pin(async move {
            let mut body = json!({ "email": admin.email, "password": admin.password });
            if let Some(name) = admin.name.as_deref().filter(|name| !name.trim().is_empty()) {
                body["name"] = json!(name);
            }
            let request = rest(
                &self.context(),
                ApiHttpMethod::Post,
                CREATE_ADMIN_PATH,
                Some(body),
            );
            let response = self.send_uncredentialed(origin, request).await?;
            if !(200..300).contains(&response.status) {
                // A server without a setup step (managed cloud) has no such route.
                if response.status == 404 {
                    return Err(AdminError::Unsupported);
                }
                // The route refuses with a plain action refusal once the server has an account.
                if serde_json::from_slice::<Value>(&response.body)
                    .is_ok_and(|body| body["name"] == "ACTION_FORBIDDEN")
                {
                    return Err(AdminError::AlreadyInitialized);
                }
            }
            admin_checked(&response, self.now_ms, None)?;
            #[derive(Deserialize)]
            struct Created {
                id: String,
                email: String,
            }
            let created: Created = decode_json(&response.body)?;
            Ok(InitialAdminCreated {
                user_id: created.id,
                email: created.email,
            })
        })
    }
}
