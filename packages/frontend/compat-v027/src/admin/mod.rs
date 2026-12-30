//! `AdminPort` and `AdminSetupPort` over the administration GraphQL schema and the setup route of
//! `0.27.5` servers.
//!
//! The settings codec reads only the keys of the typed allowlist, so every other server setting
//! stops at this boundary.

mod accounts;
mod errors;
mod settings;
mod setup;

use affine_client::{
    admin::{
        AdminError, AdminFuture, AdminPort, AdminResult, AdminSettings, AdminUser, AdminViewer,
        ConfigOutcome, ImportOutcome, MailDeliverySummary, MailerConfig, NewUser, ServerAbout,
        ServerRelease, SettingsChange, SigningKey, SigningKeySource, SigningKeyStatus,
        SigningKeysSummary, UserPage, UserPatch, UserQuery, ValidationIssue,
    },
    remote::ServerDeployment,
};
use affine_store::AccountScope;
use serde_json::{Value, json};

use self::errors::{Refine, admin_checked, not_self};
use crate::{
    billing::{WireLicense, decode_server_license, is_missing_graphql_field},
    http::{CompatV027Adapter, RawHttpTransport, decode_graphql_value, protocol, query},
    json_decode::{
        as_object, default_string_vec, opt_object, opt_str, req_bool, req_f64, req_object, req_str,
        req_string, req_string_vec, req_u32, val_array,
    },
    members::parse_time_ms,
    probe_api::decode_server_deployment,
};

const VIEWER: &str = "query getCurrentUserFeatures { currentUser { id features } }";
const ABOUT: &str = "query adminServerConfig { serverConfig { version type features availableUpgrade { version url changelog publishedAt } } }";
const GET_INSTANCE_LICENSE: &str = "query getInstanceLicense { instanceLicense { activationMode expiredAt installedAt organization quantity readOnly recurring scope validatedAt variant } }";
const SIGNING_KEYS: &str = "query authSigningKeys { authSigningKeys { id status source createdAt retiredAt verifyUntil canDelete } }";
const ROTATE_SIGNING_KEY: &str = "mutation rotateAuthSigningKey($expectedActiveKeyId: String!) { rotateAuthSigningKey(expectedActiveKeyId: $expectedActiveKeyId) { id status source createdAt retiredAt verifyUntil canDelete } }";
const DELETE_SIGNING_KEY: &str = "mutation deleteAuthSigningKey($id: String!) { deleteAuthSigningKey(id: $id) { id status source createdAt retiredAt verifyUntil canDelete } }";
const MAIL_DELIVERIES: &str = "query adminMailDeliveries($input: AdminMailDeliveriesInput) { adminMailDeliveries(input: $input) { summary { total sent failed skipped canceled queued sending retryWait successRate } } }";
const MAIL_WINDOW_HOURS: u32 = 24;
/// The user feature that makes an account an administrator.
const ADMIN_FEATURE: &str = "Admin";

fn optional_time(value: Option<&str>) -> AdminResult<Option<i64>> {
    value
        .map(parse_time_ms)
        .transpose()
        .map_err(AdminError::from)
}

/// A key change that the server refuses as invalid input means that another administrator
/// changed the keys since they were read.
fn signing_key_conflict(error: &errors::ServerError<'_>) -> Option<AdminError> {
    error
        .is(&["INVALID_APP_CONFIG_INPUT"])
        .then(|| AdminError::Conflict(error.message.to_owned()))
}

fn decode_signing_keys(value: &Value) -> AdminResult<SigningKeysSummary> {
    let items = val_array(value).map_err(|_| AdminError::from(protocol("Invalid signing keys")))?;
    let keys = items
        .iter()
        .map(|item| {
            let obj =
                as_object(item).map_err(|_| AdminError::from(protocol("Invalid signing keys")))?;
            let id = req_string(obj, "id")
                .map_err(|_| AdminError::from(protocol("Invalid signing keys")))?;
            let raw_status = req_str(obj, "status")
                .map_err(|_| AdminError::from(protocol("Invalid signing keys")))?;
            let raw_source = req_str(obj, "source")
                .map_err(|_| AdminError::from(protocol("Invalid signing keys")))?;
            let created_at = opt_str(obj, "createdAt")
                .map_err(|_| AdminError::from(protocol("Invalid signing keys")))?;
            let retired_at = opt_str(obj, "retiredAt")
                .map_err(|_| AdminError::from(protocol("Invalid signing keys")))?;
            let verify_until = opt_str(obj, "verifyUntil")
                .map_err(|_| AdminError::from(protocol("Invalid signing keys")))?;
            let can_delete = req_bool(obj, "canDelete")
                .map_err(|_| AdminError::from(protocol("Invalid signing keys")))?;
            Ok(SigningKey {
                status: match raw_status {
                    "active" => SigningKeyStatus::Active,
                    "retiring" => SigningKeyStatus::Retiring,
                    _ => return Err(AdminError::from(protocol("Unknown signing key status"))),
                },
                source: match raw_source {
                    "auto" => SigningKeySource::Auto,
                    "admin" => SigningKeySource::Admin,
                    _ => return Err(AdminError::from(protocol("Unknown signing key source"))),
                },
                created_at_ms: optional_time(created_at)?,
                retired_at_ms: optional_time(retired_at)?,
                verify_until_ms: optional_time(verify_until)?,
                can_delete,
                id,
            })
        })
        .collect::<AdminResult<_>>()?;
    Ok(SigningKeysSummary { keys })
}

impl<T: RawHttpTransport> CompatV027Adapter<T> {
    /// Send one administration query with the credentials of `scope`. `refine` reads the
    /// server errors of this operation.
    async fn admin_graphql_with(
        &mut self,
        scope: &AccountScope,
        (operation, document, variables): (&str, &str, Value),
        refine: Option<Refine<'_>>,
    ) -> AdminResult<Value> {
        let context = self.scoped_context(scope)?;
        let request = query(&context, operation, document, variables)?;
        let response = self.send(&scope.origin, request).await?;
        admin_checked(&response, self.now_ms, refine)?;
        decode_graphql_value(&response, self.now_ms).map_err(AdminError::from)
    }

    async fn admin_graphql(
        &mut self,
        scope: &AccountScope,
        operation: &str,
        document: &str,
        variables: Value,
    ) -> AdminResult<Value> {
        self.admin_graphql_with(scope, (operation, document, variables), None)
            .await
    }

    async fn admin_signing_keys(
        &mut self,
        scope: &AccountScope,
        operation: &str,
        document: &str,
        variables: Value,
    ) -> AdminResult<SigningKeysSummary> {
        let data = self
            .admin_graphql_with(
                scope,
                (operation, document, variables),
                Some(&signing_key_conflict),
            )
            .await?;
        decode_signing_keys(&data[operation])
    }
}

impl<T: RawHttpTransport> AdminPort for CompatV027Adapter<T> {
    fn viewer<'a>(&'a mut self, scope: &'a AccountScope) -> AdminFuture<'a, AdminViewer> {
        Box::pin(async move {
            let data = self
                .admin_graphql(scope, "getCurrentUserFeatures", VIEWER, json!({}))
                .await?;
            let user =
                opt_object(as_object(&data)?, "currentUser")?.ok_or(AdminError::SessionExpired)?;
            let id = req_string(user, "id")?;
            let features = req_string_vec(user, "features")?;
            if id != scope.user_id {
                return Err(AdminError::SessionExpired);
            }
            Ok(AdminViewer {
                is_admin: features.iter().any(|feature| feature == ADMIN_FEATURE),
                user_id: id,
            })
        })
    }

    fn list_users<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        query: &'a UserQuery,
    ) -> AdminFuture<'a, UserPage> {
        Box::pin(self.admin_list_users(scope, query))
    }

    fn user_by_email<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        email: &'a str,
    ) -> AdminFuture<'a, Option<AdminUser>> {
        Box::pin(self.admin_user_by_email(scope, email))
    }

    fn create_user<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        user: &'a NewUser,
    ) -> AdminFuture<'a, String> {
        Box::pin(self.admin_create_user(scope, user))
    }

    fn update_user<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        user_id: &'a str,
        patch: &'a UserPatch,
    ) -> AdminFuture<'a, ()> {
        Box::pin(self.admin_update_user(scope, user_id, patch))
    }

    fn suspend_user<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        user_id: &'a str,
    ) -> AdminFuture<'a, ()> {
        // `0.27` servers have no suspension that keeps the account: `banUser` recreates it.
        Box::pin(async move {
            not_self(scope, user_id)?;
            Err(AdminError::Unsupported)
        })
    }

    fn restore_user<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        user_id: &'a str,
    ) -> AdminFuture<'a, ()> {
        Box::pin(self.admin_restore_user(scope, user_id))
    }

    fn ban_user<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        user_id: &'a str,
    ) -> AdminFuture<'a, ()> {
        Box::pin(self.admin_ban_user(scope, user_id))
    }

    fn delete_user<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        user_id: &'a str,
    ) -> AdminFuture<'a, ()> {
        Box::pin(self.admin_delete_user(scope, user_id))
    }

    fn import_users<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        users: &'a [NewUser],
    ) -> AdminFuture<'a, Vec<ImportOutcome>> {
        Box::pin(self.admin_import_users(scope, users))
    }

    fn password_reset_link<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        user_id: &'a str,
    ) -> AdminFuture<'a, String> {
        Box::pin(self.admin_password_reset_link(scope, user_id))
    }

    fn set_admin<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        user_id: &'a str,
        admin: bool,
    ) -> AdminFuture<'a, ()> {
        Box::pin(self.admin_set_admin(scope, user_id, admin))
    }

    fn settings<'a>(&'a mut self, scope: &'a AccountScope) -> AdminFuture<'a, AdminSettings> {
        Box::pin(self.admin_settings(scope))
    }

    fn validate_settings<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        change: &'a SettingsChange,
    ) -> AdminFuture<'a, Vec<ValidationIssue>> {
        Box::pin(self.admin_validate_settings(scope, change))
    }

    fn apply_settings<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        change: &'a SettingsChange,
    ) -> AdminFuture<'a, ConfigOutcome> {
        Box::pin(self.admin_apply_settings(scope, change))
    }

    fn send_test_email<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        mailer: &'a MailerConfig,
    ) -> AdminFuture<'a, ()> {
        Box::pin(self.admin_send_test_email(scope, mailer))
    }

    fn mail_delivery_summary<'a>(
        &'a mut self,
        scope: &'a AccountScope,
    ) -> AdminFuture<'a, MailDeliverySummary> {
        Box::pin(async move {
            let data = self
                .admin_graphql(
                    scope,
                    "adminMailDeliveries",
                    MAIL_DELIVERIES,
                    json!({ "input": { "hours": MAIL_WINDOW_HOURS } }),
                )
                .await?;
            let deliveries = req_object(as_object(&data)?, "adminMailDeliveries")?;
            let summary = req_object(deliveries, "summary")?;
            Ok(MailDeliverySummary {
                window_hours: MAIL_WINDOW_HOURS,
                total: req_u32(summary, "total")?,
                sent: req_u32(summary, "sent")?,
                failed: req_u32(summary, "failed")?,
                skipped: req_u32(summary, "skipped")?,
                canceled: req_u32(summary, "canceled")?,
                queued: req_u32(summary, "queued")?,
                sending: req_u32(summary, "sending")?,
                retry_wait: req_u32(summary, "retryWait")?,
                success_rate: req_f64(summary, "successRate")?.clamp(0.0, 1.0),
            })
        })
    }

    fn signing_keys<'a>(
        &'a mut self,
        scope: &'a AccountScope,
    ) -> AdminFuture<'a, SigningKeysSummary> {
        Box::pin(self.admin_signing_keys(scope, "authSigningKeys", SIGNING_KEYS, json!({})))
    }

    fn rotate_signing_key<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        expected_active_key_id: &'a str,
    ) -> AdminFuture<'a, SigningKeysSummary> {
        Box::pin(self.admin_signing_keys(
            scope,
            "rotateAuthSigningKey",
            ROTATE_SIGNING_KEY,
            json!({ "expectedActiveKeyId": expected_active_key_id }),
        ))
    }

    fn delete_signing_key<'a>(
        &'a mut self,
        scope: &'a AccountScope,
        key_id: &'a str,
    ) -> AdminFuture<'a, SigningKeysSummary> {
        Box::pin(self.admin_signing_keys(
            scope,
            "deleteAuthSigningKey",
            DELETE_SIGNING_KEY,
            json!({ "id": key_id }),
        ))
    }

    fn about<'a>(&'a mut self, scope: &'a AccountScope) -> AdminFuture<'a, ServerAbout> {
        Box::pin(async move {
            let data = self
                .admin_graphql(scope, "adminServerConfig", ABOUT, json!({}))
                .await?;
            let config = req_object(as_object(&data)?, "serverConfig")?;
            let server_version = req_string(config, "version")?;
            let kind = req_str(config, "type")?;
            let features = default_string_vec(config, "features")?;
            let deployment = decode_server_deployment(kind).ok();
            let is_free_oss = features.iter().any(|f| f == "SelfhostedOss");
            let available_upgrade = match opt_object(config, "availableUpgrade")? {
                Some(release) => Some(ServerRelease {
                    published_at_ms: optional_time(opt_str(release, "publishedAt")?)?,
                    version: req_string(release, "version")?,
                    url: req_string(release, "url")?,
                    changelog: req_string(release, "changelog")?,
                }),
                None => None,
            };
            let license = if deployment == Some(ServerDeployment::Selfhosted) && !is_free_oss {
                let context = self.scoped_context(scope)?;
                let request = query(
                    &context,
                    "getInstanceLicense",
                    GET_INSTANCE_LICENSE,
                    json!({}),
                )?;
                let response = self.send(&scope.origin, request).await?;
                if is_missing_graphql_field(
                    &response,
                    &[
                        "instanceLicense",
                        "activationMode",
                        "scope",
                        "organization",
                        "readOnly",
                    ],
                    &["Query", "License"],
                ) {
                    None
                } else {
                    admin_checked(&response, self.now_ms, None)?;
                    let license_data = decode_graphql_value(&response, self.now_ms)?;
                    opt_object(as_object(&license_data)?, "instanceLicense")?
                        .map(|obj| WireLicense::decode_obj(obj).and_then(decode_server_license))
                        .transpose()?
                }
            } else {
                None
            };
            Ok(ServerAbout {
                deployment,
                server_version,
                available_upgrade,
                license,
            })
        })
    }
}
