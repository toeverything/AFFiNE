//! The typed settings allowlist over the generic app configuration of `0.27` servers.
//!
//! Reads pick the allowlisted keys out of the configuration and drop the rest. Writes come only
//! from `SettingsChange`, so no other module or key ever reaches the server.

use affine_client::{
    admin::{
        AccessPasswordConfig, AccessPasswordPatch, AdminError, AdminField, AdminResult,
        AdminSettings, ConfigOutcome, ConfigSource, InfraSummary, IssueReason, MailerConfig,
        MailerPatch, MailerSettings, OAuthProviderChange, OAuthProviderConfig,
        OAuthProviderSummary, ObjectStorageConfig, ObjectStorageSummary, PasswordLimits,
        R2Jurisdiction, ServerBasicsConfig, ServerBasicsPatch, SettingsChange, ValidationIssue,
    },
    remote::OAuthProvider,
};
use affine_store::AccountScope;
use serde_json::{Map, Value, json};

use super::errors::ServerError;
use crate::{
    http::{CompatV027Adapter, RawHttpTransport, protocol},
    json_decode::{as_object, opt_str, req_bool, req_field, req_str, val_array},
};

const APP_CONFIG: &str = "query appConfig { appConfig appConfigMetadata }";
const VALIDATE: &str = "query validateConfig($updates: [UpdateAppConfigInput!]!) { validateAppConfig(updates: $updates) { module key valid error } }";
const UPDATE: &str = "mutation updateAppConfig($updates: [UpdateAppConfigInput!]!) { updateAppConfig(updates: $updates) }";
const SEND_TEST_EMAIL: &str =
    "mutation sendTestEmail($config: JSONObject!) { sendTestEmail(config: $config) }";

/// Every `(module, key)` that the administration pages write, with its form field.
const FIELDS: &[(&str, &str, AdminField)] = &[
    ("server", "name", AdminField::ServerName),
    ("server", "externalUrl", AdminField::ExternalUrl),
    ("server", "hosts", AdminField::Hosts),
    ("auth", "allowSignup", AdminField::AllowSignup),
    (
        "auth",
        "allowSignupForOauth",
        AdminField::AllowSignupForOauth,
    ),
    (
        "auth",
        "requireEmailDomainVerification",
        AdminField::RequireEmailDomainVerification,
    ),
    (
        "auth",
        "passwordRequirements",
        AdminField::PasswordRequirements,
    ),
    ("mailer", "SMTP.name", AdminField::SmtpName),
    ("mailer", "SMTP.host", AdminField::SmtpHost),
    ("mailer", "SMTP.port", AdminField::SmtpPort),
    ("mailer", "SMTP.username", AdminField::SmtpUsername),
    ("mailer", "SMTP.password", AdminField::SmtpPassword),
    ("mailer", "SMTP.sender", AdminField::SmtpSender),
    ("mailer", "SMTP.ignoreTLS", AdminField::SmtpIgnoreTls),
    ("storages", "blob.storage", AdminField::ObjectStorage),
    (
        "oauth",
        "providers.google",
        AdminField::OAuthProvider(OAuthProvider::Google),
    ),
    (
        "oauth",
        "providers.github",
        AdminField::OAuthProvider(OAuthProvider::GitHub),
    ),
    (
        "oauth",
        "providers.apple",
        AdminField::OAuthProvider(OAuthProvider::Apple),
    ),
    (
        "oauth",
        "providers.oidc",
        AdminField::OAuthProvider(OAuthProvider::Oidc),
    ),
];

/// The form field of an allowlisted `(module, key)`. Any other key has none.
pub(super) fn field_of(module: &str, key: &str) -> Option<AdminField> {
    FIELDS
        .iter()
        .find(|(m, k, _)| *m == module && *k == key)
        .map(|(_, _, field)| *field)
}

fn provider_key(provider: OAuthProvider) -> &'static str {
    match provider {
        OAuthProvider::Google => "providers.google",
        OAuthProvider::GitHub => "providers.github",
        OAuthProvider::Apple => "providers.apple",
        OAuthProvider::Oidc => "providers.oidc",
    }
}

/// The value at the dotted `key` of `module`, or `Value::Null`.
fn at<'v>(root: &'v Value, module: &str, key: &str) -> &'v Value {
    key.split('.')
        .fold(&root[module], |value, part| &value[part])
}

fn text(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_owned()
}

fn required_bool(config: &Value, module: &str, key: &str) -> AdminResult<bool> {
    at(config, module, key)
        .as_bool()
        .ok_or_else(|| AdminError::from(protocol("Missing server setting")))
}

fn number<N: TryFrom<u64>>(value: &Value) -> Option<N> {
    value.as_u64().and_then(|value| N::try_from(value).ok())
}

fn source(metadata: &Value, module: &str, key: &str) -> ConfigSource {
    match at(metadata, module, key)["source"].as_str() {
        Some("file") => ConfigSource::File,
        Some("environment") => ConfigSource::Environment,
        Some("database") => ConfigSource::Database,
        _ => ConfigSource::Default,
    }
}

fn configured(metadata: &Value, module: &str, key: &str) -> bool {
    at(metadata, module, key)["configured"].as_bool() == Some(true)
}

/// Read the allowlisted settings out of the configuration and its metadata.
pub(super) fn decode_settings(config: &Value, metadata: &Value) -> AdminResult<AdminSettings> {
    let limits = at(config, "auth", "passwordRequirements");
    let password_requirements = PasswordLimits {
        min_length: number(&limits["min"])
            .ok_or_else(|| AdminError::from(protocol("Missing password limits")))?,
        max_length: number(&limits["max"])
            .ok_or_else(|| AdminError::from(protocol("Missing password limits")))?,
    };
    let smtp = |key: &str| at(config, "mailer", key);
    Ok(AdminSettings {
        basics: ServerBasicsConfig {
            name: at(config, "server", "name")
                .as_str()
                .filter(|name| !name.is_empty())
                .map(str::to_owned),
            external_url: text(at(config, "server", "externalUrl")),
            hosts: at(config, "server", "hosts")
                .as_array()
                .map(|hosts| {
                    hosts
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default(),
        },
        access: AccessPasswordConfig {
            allow_signup: required_bool(config, "auth", "allowSignup")?,
            allow_signup_for_oauth: required_bool(config, "auth", "allowSignupForOauth")?,
            require_email_domain_verification: required_bool(
                config,
                "auth",
                "requireEmailDomainVerification",
            )?,
            password_requirements,
        },
        mailer: MailerSettings {
            config: MailerConfig {
                name: text(smtp("SMTP.name")),
                host: text(smtp("SMTP.host")),
                port: number(smtp("SMTP.port")).unwrap_or_default(),
                username: text(smtp("SMTP.username")),
                password: None,
                sender: text(smtp("SMTP.sender")),
                ignore_tls: smtp("SMTP.ignoreTLS").as_bool() == Some(true),
            },
            password_configured: configured(metadata, "mailer", "SMTP.password"),
        },
        storage: ObjectStorageSummary {
            configured: configured(metadata, "storages", "blob.storage"),
            source: source(metadata, "storages", "blob.storage"),
        },
        oauth: OAuthProvider::ALL
            .into_iter()
            .map(|provider| OAuthProviderSummary {
                provider,
                configured: configured(metadata, "oauth", provider_key(provider)),
                source: source(metadata, "oauth", provider_key(provider)),
            })
            .collect(),
        infra: InfraSummary {
            database_configured: configured(metadata, "db", "datasourceUrl"),
            redis_host: at(config, "redis", "host").as_str().map(str::to_owned),
            redis_port: number(at(config, "redis", "port")),
            redis_db: number(at(config, "redis", "db")),
            indexer_provider: at(config, "indexer", "provider.type")
                .as_str()
                .map(str::to_owned),
            indexer_endpoint: at(config, "indexer", "provider.endpoint")
                .as_str()
                .filter(|endpoint| !endpoint.is_empty())
                .map(without_userinfo),
            listen_addr: at(config, "server", "listenAddr")
                .as_str()
                .map(str::to_owned),
            port: number(at(config, "server", "port")),
            trusted_cloudflare_headers: at(config, "auth", "trustedCloudflareHeaders").as_bool()
                == Some(true),
        },
    })
}

/// `url` without the user name and password of its authority.
fn without_userinfo(url: &str) -> String {
    let Some(scheme_end) = url.find("://").map(|at| at + 3) else {
        return url.to_owned();
    };
    let authority_end = url[scheme_end..]
        .find(['/', '?', '#'])
        .map_or(url.len(), |at| scheme_end + at);
    match url[scheme_end..authority_end].rfind('@') {
        Some(at) => format!("{}{}", &url[..scheme_end], &url[scheme_end + at + 1..]),
        None => url.to_owned(),
    }
}

fn set(module: &str, key: &str, value: Value) -> Value {
    json!({ "module": module, "key": key, "value": value })
}

fn clear(module: &str, key: &str) -> Value {
    json!({ "module": module, "key": key, "clear": true })
}

fn storage_value(storage: &ObjectStorageConfig) -> Value {
    match storage {
        ObjectStorageConfig::Local { bucket, path } => {
            json!({ "provider": "fs", "bucket": bucket, "config": { "path": path } })
        }
        ObjectStorageConfig::S3 {
            bucket,
            region,
            endpoint,
            access_key_id,
            secret_access_key,
            force_path_style,
        } => {
            let mut config = json!({
                "region": region,
                "credentials": { "accessKeyId": access_key_id, "secretAccessKey": secret_access_key },
                "forcePathStyle": force_path_style,
            });
            if let Some(endpoint) = endpoint.as_deref().filter(|endpoint| !endpoint.is_empty()) {
                config["endpoint"] = json!(endpoint);
            }
            json!({ "provider": "aws-s3", "bucket": bucket, "config": config })
        }
        ObjectStorageConfig::R2 {
            bucket,
            account_id,
            jurisdiction,
            access_key_id,
            secret_access_key,
        } => json!({
            "provider": "cloudflare-r2",
            "bucket": bucket,
            "config": {
                "accountId": account_id,
                "jurisdiction": match jurisdiction {
                    R2Jurisdiction::Default => "default",
                    R2Jurisdiction::Eu => "eu",
                },
                "credentials": { "accessKeyId": access_key_id, "secretAccessKey": secret_access_key },
            },
        }),
    }
}

fn provider_value(config: &OAuthProviderConfig) -> Value {
    let mut args = Map::new();
    if let Some(key) = &config.apple_key {
        args.insert("keyId".into(), json!(key.key_id));
        args.insert("teamId".into(), json!(key.team_id));
        args.insert("privateKey".into(), json!(key.private_key));
    }
    let mut value = json!({ "clientId": config.client_id, "args": args });
    if !config.client_secret.is_empty() {
        value["clientSecret"] = json!(config.client_secret);
    }
    if let Some(oidc) = &config.oidc {
        value["issuer"] = json!(oidc.issuer);
        value["allowPrivateNetwork"] = json!(oidc.allow_private_network);
    }
    value
}

/// Push `set(module, key, value)` for each setting that a patch changes.
fn push<T: serde::Serialize>(out: &mut Vec<Value>, module: &str, key: &str, value: &Option<T>) {
    if let Some(value) = value {
        out.push(set(module, key, json!(value)));
    }
}

/// The app configuration updates of one change. A patch writes only the settings that it
/// changes, so a value that an environment variable or the configuration file sets stays in
/// charge. Storage and a sign-in provider are one setting each and go whole.
pub(super) fn updates(change: &SettingsChange) -> Vec<Value> {
    let mut out = Vec::new();
    match change {
        SettingsChange::Basics(ServerBasicsPatch {
            name,
            external_url,
            hosts,
        }) => {
            match name {
                Some(Some(name)) => out.push(set("server", "name", json!(name))),
                Some(None) => out.push(clear("server", "name")),
                None => {}
            }
            push(&mut out, "server", "externalUrl", external_url);
            push(&mut out, "server", "hosts", hosts);
        }
        SettingsChange::Access(AccessPasswordPatch {
            allow_signup,
            allow_signup_for_oauth,
            require_email_domain_verification,
            password_requirements,
        }) => {
            push(&mut out, "auth", "allowSignup", allow_signup);
            push(
                &mut out,
                "auth",
                "allowSignupForOauth",
                allow_signup_for_oauth,
            );
            push(
                &mut out,
                "auth",
                "requireEmailDomainVerification",
                require_email_domain_verification,
            );
            if let Some(limits) = password_requirements {
                out.push(set(
                    "auth",
                    "passwordRequirements",
                    json!({ "min": limits.min_length, "max": limits.max_length }),
                ));
            }
        }
        SettingsChange::Mailer(MailerPatch {
            name,
            host,
            port,
            username,
            password,
            sender,
            ignore_tls,
        }) => {
            push(&mut out, "mailer", "SMTP.name", name);
            push(&mut out, "mailer", "SMTP.host", host);
            push(&mut out, "mailer", "SMTP.port", port);
            push(&mut out, "mailer", "SMTP.username", username);
            push(&mut out, "mailer", "SMTP.password", password);
            push(&mut out, "mailer", "SMTP.sender", sender);
            push(&mut out, "mailer", "SMTP.ignoreTLS", ignore_tls);
        }
        SettingsChange::Storage(storage) => {
            out.push(set("storages", "blob.storage", storage_value(storage)));
        }
        SettingsChange::OAuth(OAuthProviderChange::Set(config)) => out.push(set(
            "oauth",
            provider_key(config.provider),
            provider_value(config),
        )),
        SettingsChange::OAuth(OAuthProviderChange::Clear(provider)) => {
            out.push(clear("oauth", provider_key(*provider)));
        }
    }
    out
}

fn issue_of(module: &str, key: &str, message: Option<&str>) -> AdminResult<ValidationIssue> {
    Ok(ValidationIssue {
        field: field_of(module, key)
            .ok_or_else(|| AdminError::from(protocol("Unknown setting in validation")))?,
        reason: IssueReason::Server(message.unwrap_or_default().to_owned()),
    })
}

/// A refusal of a whole settings change. The server names no setting, so the group field of
/// `change` stands for it.
fn group_refusal(change: &SettingsChange, error: &ServerError<'_>) -> Option<AdminError> {
    if error.is(&["RESOURCE_ALREADY_EXISTS"]) {
        return Some(AdminError::Conflict(error.message.to_owned()));
    }
    error
        .is(&[
            "INVALID_APP_CONFIG_INPUT",
            "INVALID_APP_CONFIG",
            "INVALID_INPUT",
            "VALIDATION_ERROR",
        ])
        .then(|| {
            AdminError::ValidationFailed(vec![ValidationIssue {
                field: change.group_field(),
                reason: IssueReason::Server(error.message.to_owned()),
            }])
        })
}

/// A refusal of the mail server: the server reports the SMTP failure as a bad request.
fn mail_refusal(error: &ServerError<'_>) -> Option<AdminError> {
    error
        .is(&["BAD_REQUEST", "INVALID_INPUT", "VALIDATION_ERROR"])
        .then_some(AdminError::MailDeliveryFailed)
}

impl<T: RawHttpTransport> CompatV027Adapter<T> {
    pub(super) async fn admin_settings(
        &mut self,
        scope: &AccountScope,
    ) -> AdminResult<AdminSettings> {
        let data = self
            .admin_graphql(scope, "appConfig", APP_CONFIG, json!({}))
            .await?;
        let obj = as_object(&data)?;
        let app_config = req_field(obj, "appConfig")?;
        let app_config_metadata = req_field(obj, "appConfigMetadata")?;
        decode_settings(app_config, app_config_metadata)
    }

    /// Send one settings request and turn a refusal of the server into its issues.
    async fn settings_request(
        &mut self,
        scope: &AccountScope,
        change: &SettingsChange,
        (operation, document): (&str, &str),
    ) -> AdminResult<Result<Value, Vec<ValidationIssue>>> {
        let result = self
            .admin_graphql_with(
                scope,
                (operation, document, json!({ "updates": updates(change) })),
                Some(&|error: &ServerError<'_>| group_refusal(change, error)),
            )
            .await;
        match result {
            Ok(data) => Ok(Ok(data)),
            Err(AdminError::ValidationFailed(issues)) => Ok(Err(issues)),
            Err(error) => Err(error),
        }
    }

    pub(super) async fn admin_validate_settings(
        &mut self,
        scope: &AccountScope,
        change: &SettingsChange,
    ) -> AdminResult<Vec<ValidationIssue>> {
        let local = change.local_issues();
        if !local.is_empty() || updates(change).is_empty() {
            return Ok(local);
        }
        let data = match self
            .settings_request(scope, change, ("validateConfig", VALIDATE))
            .await?
        {
            Ok(data) => data,
            Err(issues) => return Ok(issues),
        };
        let err = || AdminError::from(protocol("Invalid validation result"));
        let checks = val_array(&data["validateAppConfig"]).map_err(|_| err())?;
        let mut issues = Vec::new();
        for item in checks {
            let obj = as_object(item).map_err(|_| err())?;
            let module = req_str(obj, "module").map_err(|_| err())?;
            let key = req_str(obj, "key").map_err(|_| err())?;
            let valid = req_bool(obj, "valid").map_err(|_| err())?;
            let error = opt_str(obj, "error").map_err(|_| err())?;
            if !valid {
                issues.push(issue_of(module, key, error)?);
            }
        }
        Ok(issues)
    }

    /// `0.27` servers store a change and report no effect, so a saved change is
    /// `ConfigOutcome::Saved`.
    pub(super) async fn admin_apply_settings(
        &mut self,
        scope: &AccountScope,
        change: &SettingsChange,
    ) -> AdminResult<ConfigOutcome> {
        let issues = self.admin_validate_settings(scope, change).await?;
        if !issues.is_empty() {
            return Ok(ConfigOutcome::Invalid(issues));
        }
        if updates(change).is_empty() {
            return Ok(ConfigOutcome::Saved);
        }
        Ok(
            match self
                .settings_request(scope, change, ("updateAppConfig", UPDATE))
                .await?
            {
                Ok(data) if data["updateAppConfig"].is_object() => ConfigOutcome::Saved,
                Ok(_) => return Err(AdminError::from(protocol("Settings change has no receipt"))),
                Err(issues) => ConfigOutcome::Invalid(issues),
            },
        )
    }

    pub(super) async fn admin_send_test_email(
        &mut self,
        scope: &AccountScope,
        mailer: &MailerConfig,
    ) -> AdminResult<()> {
        let mut config = json!({
            "name": mailer.name,
            "host": mailer.host,
            "port": mailer.port,
            "sender": mailer.sender,
            "username": mailer.username,
            "ignoreTLS": mailer.ignore_tls,
        });
        if let Some(password) = &mailer.password {
            config["password"] = json!(password);
        }
        let data: Value = self
            .admin_graphql_with(
                scope,
                (
                    "sendTestEmail",
                    SEND_TEST_EMAIL,
                    json!({ "config": config }),
                ),
                Some(&mail_refusal),
            )
            .await?;
        match data["sendTestEmail"].as_bool() {
            Some(true) => Ok(()),
            Some(false) => Err(AdminError::MailDeliveryFailed),
            None => Err(AdminError::from(protocol("Test email has no receipt"))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn userinfo_leaves_endpoint_urls() {
        for (url, shown) in [
            ("http://search:9308", "http://search:9308"),
            (
                "https://user:pass@search.example.com:9200/x",
                "https://search.example.com:9200/x",
            ),
            (
                "https://key@search.example.com?a=b@c",
                "https://search.example.com?a=b@c",
            ),
            ("search:9308", "search:9308"),
        ] {
            assert_eq!(without_userinfo(url), shown, "{url}");
        }
    }
}
