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
use serde::Deserialize;
use serde_json::{Value, json};

use self::errors::{Refine, admin_checked, not_self};
use crate::{
    billing::{WireLicense, decode_server_license, is_missing_graphql_field},
    http::{CompatV027Adapter, RawHttpTransport, decode_graphql, protocol, query},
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

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireSigningKey {
    id: String,
    status: String,
    source: String,
    created_at: Option<String>,
    retired_at: Option<String>,
    verify_until: Option<String>,
    can_delete: bool,
}

fn signing_keys(keys: Vec<WireSigningKey>) -> AdminResult<SigningKeysSummary> {
    let keys = keys
        .into_iter()
        .map(|key| {
            Ok(SigningKey {
                status: match key.status.as_str() {
                    "active" => SigningKeyStatus::Active,
                    "retiring" => SigningKeyStatus::Retiring,
                    _ => return Err(AdminError::from(protocol("Unknown signing key status"))),
                },
                source: match key.source.as_str() {
                    "auto" => SigningKeySource::Auto,
                    "admin" => SigningKeySource::Admin,
                    _ => return Err(AdminError::from(protocol("Unknown signing key source"))),
                },
                created_at_ms: optional_time(key.created_at.as_deref())?,
                retired_at_ms: optional_time(key.retired_at.as_deref())?,
                verify_until_ms: optional_time(key.verify_until.as_deref())?,
                can_delete: key.can_delete,
                id: key.id,
            })
        })
        .collect::<AdminResult<_>>()?;
    Ok(SigningKeysSummary { keys })
}

impl<T: RawHttpTransport> CompatV027Adapter<T> {
    /// Send one administration query with the credentials of `scope`. `refine` reads the
    /// server errors of this operation.
    async fn admin_graphql_with<D: serde::de::DeserializeOwned>(
        &mut self,
        scope: &AccountScope,
        (operation, document, variables): (&str, &str, Value),
        refine: Option<Refine<'_>>,
    ) -> AdminResult<D> {
        let context = self.scoped_context(scope)?;
        let request = query(&context, operation, document, variables)?;
        let response = self.send(&scope.origin, request).await?;
        admin_checked(&response, self.now_ms, refine)?;
        decode_graphql(&response, self.now_ms).map_err(AdminError::from)
    }

    async fn admin_graphql<D: serde::de::DeserializeOwned>(
        &mut self,
        scope: &AccountScope,
        operation: &str,
        document: &str,
        variables: Value,
    ) -> AdminResult<D> {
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
        let mut data: Value = self
            .admin_graphql_with(
                scope,
                (operation, document, variables),
                Some(&signing_key_conflict),
            )
            .await?;
        let keys = serde_json::from_value(data[operation].take())
            .map_err(|_| AdminError::from(protocol("Invalid signing keys")))?;
        signing_keys(keys)
    }
}

impl<T: RawHttpTransport> AdminPort for CompatV027Adapter<T> {
    fn viewer<'a>(&'a mut self, scope: &'a AccountScope) -> AdminFuture<'a, AdminViewer> {
        Box::pin(async move {
            #[derive(Deserialize)]
            #[serde(rename_all = "camelCase")]
            struct Data {
                current_user: Option<User>,
            }
            #[derive(Deserialize)]
            struct User {
                id: String,
                features: Vec<String>,
            }
            let data: Data = self
                .admin_graphql(scope, "getCurrentUserFeatures", VIEWER, json!({}))
                .await?;
            let user = data
                .current_user
                .filter(|user| user.id == scope.user_id)
                .ok_or(AdminError::SessionExpired)?;
            Ok(AdminViewer {
                is_admin: user.features.iter().any(|feature| feature == ADMIN_FEATURE),
                user_id: user.id,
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
            #[derive(Deserialize)]
            #[serde(rename_all = "camelCase")]
            struct Data {
                admin_mail_deliveries: Deliveries,
            }
            #[derive(Deserialize)]
            struct Deliveries {
                summary: Summary,
            }
            #[derive(Deserialize)]
            #[serde(rename_all = "camelCase")]
            struct Summary {
                total: u32,
                sent: u32,
                failed: u32,
                skipped: u32,
                canceled: u32,
                queued: u32,
                sending: u32,
                retry_wait: u32,
                success_rate: f64,
            }
            let data: Data = self
                .admin_graphql(
                    scope,
                    "adminMailDeliveries",
                    MAIL_DELIVERIES,
                    json!({ "input": { "hours": MAIL_WINDOW_HOURS } }),
                )
                .await?;
            let summary = data.admin_mail_deliveries.summary;
            Ok(MailDeliverySummary {
                window_hours: MAIL_WINDOW_HOURS,
                total: summary.total,
                sent: summary.sent,
                failed: summary.failed,
                skipped: summary.skipped,
                canceled: summary.canceled,
                queued: summary.queued,
                sending: summary.sending,
                retry_wait: summary.retry_wait,
                success_rate: summary.success_rate.clamp(0.0, 1.0),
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
            #[derive(Deserialize)]
            #[serde(rename_all = "camelCase")]
            struct Data {
                server_config: Config,
            }
            #[derive(Deserialize)]
            #[serde(rename_all = "camelCase")]
            struct Config {
                version: String,
                #[serde(rename = "type")]
                kind: String,
                #[serde(default)]
                features: Vec<String>,
                available_upgrade: Option<Release>,
            }
            #[derive(Deserialize)]
            #[serde(rename_all = "camelCase")]
            struct Release {
                version: String,
                url: String,
                changelog: String,
                published_at: Option<String>,
            }
            #[derive(Deserialize)]
            #[serde(rename_all = "camelCase")]
            struct InstanceLicenseData {
                #[serde(default)]
                instance_license: Option<WireLicense>,
            }
            let data: Data = self
                .admin_graphql(scope, "adminServerConfig", ABOUT, json!({}))
                .await?;
            let config = data.server_config;
            let deployment = decode_server_deployment(&config.kind).ok();
            let is_free_oss = config.features.iter().any(|f| f == "SelfhostedOss");
            let available_upgrade = match config.available_upgrade {
                Some(release) => Some(ServerRelease {
                    published_at_ms: optional_time(release.published_at.as_deref())?,
                    version: release.version,
                    url: release.url,
                    changelog: release.changelog,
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
                    let license_data: InstanceLicenseData = decode_graphql(&response, self.now_ms)?;
                    license_data
                        .instance_license
                        .map(decode_server_license)
                        .transpose()?
                }
            } else {
                None
            };
            Ok(ServerAbout {
                deployment,
                server_version: config.version,
                available_upgrade,
                license,
            })
        })
    }
}
